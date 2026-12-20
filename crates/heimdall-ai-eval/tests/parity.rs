//! The eval against what the Python reference wrote (`scripts/rust_parity/ai_eval_fixtures.py`):
//! the corpus reader, `fold`, `expected.jsonl` lines, scoring, totals, the gate and whole runs on a
//! scripted provider. `AI_EVAL_PARITY_DIR` points the tests at a fuzz run's files instead.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::LazyLock;

use heimdall_adapter_sdk::pyjson::{self, PyJson};
use heimdall_adapters::ai_extract::parse::Extraction;
use heimdall_ai_eval::corpus::{self, Document, ExpectedDoc};
use heimdall_ai_eval::run::{RunConfig, doc_json, evaluate};
use heimdall_ai_eval::score::{Totals, gate, score_doc, totals};
use heimdall_ai_eval::testing::{ScriptedProvider, Step};
use pretty_assertions::assert_eq;
use sha2::{Digest, Sha256};

fn fixture(name: &str) -> PyJson {
    let dir = std::env::var_os("AI_EVAL_PARITY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"));
    pyjson::loads(&std::fs::read(dir.join(name)).unwrap()).unwrap()
}

static DOCS: LazyLock<Vec<Document>> = LazyLock::new(|| corpus::load(&corpus::corpus_dir()).unwrap());

fn doc(name: &str) -> &'static Document {
    DOCS.iter().find(|d| d.name() == name).unwrap()
}

fn s(v: &PyJson) -> &str {
    v.as_str().unwrap()
}

fn list(v: &PyJson) -> &[PyJson] {
    match v {
        PyJson::List(items) => items,
        other => panic!("not a list: {other:?}"),
    }
}

fn field<'a>(v: &'a PyJson, name: &str) -> &'a PyJson {
    v.get(name).unwrap_or_else(|| panic!("no {name}"))
}

fn int(v: &PyJson) -> i64 {
    match v {
        PyJson::Int(d) => d.parse().unwrap(),
        other => panic!("not an int: {other:?}"),
    }
}

fn float(v: &PyJson) -> f64 {
    match v {
        PyJson::Float(f) => *f,
        PyJson::Int(d) => d.parse().unwrap(),
        other => panic!("not a number: {other:?}"),
    }
}

fn opt_str(v: &PyJson) -> Option<String> {
    v.as_str().map(str::to_owned)
}

fn to_serde(v: &PyJson) -> serde_json::Value {
    serde_json::from_str(&pyjson::dumps(v, &pyjson::DumpOptions::default())).unwrap()
}

fn strings(v: &PyJson) -> Vec<String> {
    list(v).iter().map(|x| s(x).to_owned()).collect()
}

fn expected_from(v: &PyJson) -> ExpectedDoc {
    ExpectedDoc {
        doc: s(field(v, "doc")).to_owned(),
        origin: s(field(v, "origin")).to_owned(),
        source_url: opt_str(field(v, "source_url")),
        original_name: opt_str(field(v, "original_name")),
        entities: list(field(v, "entities"))
            .iter()
            .map(|e| corpus::ExpectedEntity {
                id: s(field(e, "id")).to_owned(),
                schemata: strings(field(e, "schemata")),
                names: strings(field(e, "names")),
                optional: matches!(field(e, "optional"), PyJson::Bool(true)),
            })
            .collect(),
        relations: list(field(v, "relations"))
            .iter()
            .map(|r| corpus::ExpectedRelation {
                schemata: strings(field(r, "schemata")),
                prop: opt_str(field(r, "prop")),
                from: s(field(r, "from")).to_owned(),
                to: s(field(r, "to")).to_owned(),
                optional: matches!(field(r, "optional"), PyJson::Bool(true)),
            })
            .collect(),
    }
}

// ---------- the corpus ----------

#[test]
fn the_corpus_reads_as_pythons() {
    let f = fixture("corpus.json");
    let want = list(field(&f, "docs"));
    assert_eq!(DOCS.len(), want.len());
    for (d, w) in DOCS.iter().zip(want) {
        assert_eq!(d.name(), s(field(w, "name")));
        assert_eq!(d.source(), s(field(w, "source")), "{}", d.name());
        assert_eq!(d.text, s(field(w, "text")), "{}", d.name());
    }
    assert_eq!(corpus::fingerprint(&corpus::corpus_dir()).unwrap(), s(field(&f, "fingerprint")));
}

#[test]
fn fold_is_pythons() {
    let f = fixture("corpus.json");
    for case in list(field(&f, "fold")) {
        let [input, output] = list(case) else { panic!() };
        assert_eq!(corpus::fold(s(input)), s(output), "{:?}", s(input));
    }
}

#[test]
fn expected_lines_validate_as_pydantic_does() {
    let f = fixture("corpus.json");
    let mut bad = Vec::new();
    for case in list(field(&f, "lines")) {
        let line = s(field(case, "line"));
        let got = corpus::validate_line(line);
        let ok = match (case.get("ok"), case.get("error")) {
            (Some(want), _) => got.as_ref().ok() == Some(&expected_from(want)),
            (_, Some(want)) => got.as_ref().err().map(String::as_str) == Some(s(want)),
            _ => panic!(),
        };
        if !ok {
            bad.push(format!("{line}\n  want {:?}\n  got  {got:?}", case.get("error").map(s)));
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} lines differ:\n{}",
        bad.len(),
        list(field(&f, "lines")).len(),
        bad.join("\n")
    );
}

#[test]
fn small_corpora_load_or_fail_as_pythons() {
    let f = fixture("corpus.json");
    let texts = field(&f, "texts").as_dict().unwrap();
    for case in list(field(&f, "corpora")) {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in texts {
            std::fs::write(dir.path().join(name.as_str()), s(text)).unwrap();
        }
        if let Some(expected) = field(case, "expected").as_str() {
            std::fs::write(dir.path().join(corpus::EXPECTED), expected).unwrap();
        }
        let tmp = dir.path().to_string_lossy().into_owned();
        match (corpus::load(dir.path()), case.get("error")) {
            (Err(e), Some(want)) => assert_eq!(e.to_string().replace(&tmp, "{tmp}"), s(want)),
            (Ok(docs), None) => {
                let want = list(field(case, "docs"));
                assert_eq!(docs.len(), want.len());
                for (d, w) in docs.iter().zip(want) {
                    assert_eq!(d.name(), s(field(w, "name")));
                    assert_eq!(d.source(), s(field(w, "source")));
                    assert_eq!(d.text, s(field(w, "text")));
                }
                assert_eq!(corpus::fingerprint(dir.path()).unwrap(), s(field(case, "fingerprint")));
            }
            (got, _) => panic!("{:?}: got {got:?}, want {:?}", field(case, "expected"), case.get("error")),
        }
    }
}

// ---------- scoring ----------

/// `[offset, length, extraction]`: the chunk is `text[offset:offset + length]`.
fn answers(doc: &Document, v: &PyJson) -> Vec<(usize, String, Extraction)> {
    list(v)
        .iter()
        .map(|a| {
            let [offset, length, extraction] = list(a) else { panic!() };
            let (offset, length) = (int(offset) as usize, int(length) as usize);
            let extraction = Extraction::from_value(&to_serde(extraction)).unwrap();
            (offset, doc.text.chars().skip(offset).take(length).collect(), extraction)
        })
        .collect()
}

fn sha(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn totals_from(v: &PyJson) -> Totals {
    Totals {
        metrics: field(v, "metrics")
            .as_dict()
            .unwrap()
            .iter()
            .map(|(k, x)| (k.as_str().to_owned(), float(x)))
            .collect(),
        support: field(v, "support")
            .as_dict()
            .unwrap()
            .iter()
            .map(|(k, x)| (k.as_str().to_owned(), int(x)))
            .collect(),
    }
}

#[test]
fn documents_score_as_pythons() {
    let f = fixture("score.json");
    let cases = list(field(&f, "cases"));
    let mut scores = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let d = doc(s(field(case, "doc")));
        let got = score_doc(d, &answers(d, field(case, "answers")));
        assert_eq!(doc_json(&got), *field(case, "score"), "case {n}: {}", s(field(case, "doc")));
        scores.push(got);
    }
    for group in list(field(&f, "totals")) {
        let chosen: Vec<_> =
            list(field(group, "scores")).iter().map(|i| scores[int(i) as usize].clone()).collect();
        assert_eq!(totals(&chosen), totals_from(group));
    }
}

#[test]
fn the_gate_is_pythons() {
    let f = fixture("score.json");
    for case in list(field(&f, "gate")) {
        let current = totals_from(field(case, "current"));
        let baseline = match field(case, "baseline") {
            PyJson::Null => None,
            b => Some(totals_from(b)),
        };
        let errors = int(field(case, "errors")) as usize;
        assert_eq!(gate(&current, baseline.as_ref(), errors), strings(field(case, "failures")));
    }
}

// ---------- runs ----------

#[tokio::test(start_paused = true)]
async fn runs_are_pythons() {
    let f = fixture("runs.json");
    for (n, case) in list(&f).iter().enumerate() {
        let docs: Vec<Document> = list(field(case, "docs")).iter().map(|d| doc(s(d)).clone()).collect();
        let c = field(case, "config");
        let config = RunConfig {
            prompt_version: match field(c, "prompt_version") {
                PyJson::Null => None,
                v => Some(int(v)),
            },
            chunk_chars: int(field(c, "chunk_chars")),
            max_chunks: int(field(c, "max_chunks")),
            interval_s: float(field(c, "interval_s")),
        };
        let p = field(case, "provider");
        let script: Vec<Step> =
            list(field(case, "script")).iter().map(|x| Step::from_json(&to_serde(x)).unwrap()).collect();
        let mut provider = ScriptedProvider::new(script);
        if s(field(p, "name")) == "ollama" {
            provider = provider.local();
        }
        provider.model = s(field(p, "model")).to_owned();
        let mut lines: Vec<String> = Vec::new();
        let mut progress = |line: &str| lines.push(line.to_owned());
        let started = tokio::time::Instant::now();
        let report = evaluate(&provider, &docs, &config, Some(&mut progress)).await.unwrap();
        let waited = started.elapsed().as_secs_f64();
        let want_wait: f64 = list(field(case, "waits")).iter().map(float).sum();
        assert!((waited - want_wait).abs() < 1e-6, "case {n}: waited {waited}, want {want_wait}");
        let prompts: Vec<(String, String, String)> =
            provider.prompts().into_iter().map(|p| (p.id, sha(&p.system), sha(&p.user))).collect();
        let want_prompts: Vec<(String, String, String)> = list(field(case, "prompts"))
            .iter()
            .map(|p| {
                (
                    s(field(p, "id")).to_owned(),
                    s(field(p, "system")).to_owned(),
                    s(field(p, "user")).to_owned(),
                )
            })
            .collect();
        assert_eq!(prompts, want_prompts, "case {n}");
        assert_eq!(lines, strings(field(case, "progress")), "case {n}");
        let mut got = pyjson::loads_str(&report.to_json()).unwrap();
        if let PyJson::Dict(pairs) = &mut got {
            for (k, v) in pairs.iter_mut() {
                if k.as_str() == "ran_at" {
                    assert_eq!(v.as_str().unwrap().len(), 25, "{v:?}");
                    *v = PyJson::str("{ran_at}");
                }
            }
        }
        assert_eq!(got, *field(case, "report"), "case {n}");
    }
}
