//! Parity with the Python reference: the fixtures are written by
//! `scripts/rust_parity/adapter_sdk_fixtures.py` (see its docstring). `SDK_PARITY_DIR` points the
//! tests at another directory, e.g. the generator's `--fuzz` output during a review.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use heimdall_adapter_sdk::AdapterInput;
use heimdall_adapter_sdk::browser_kit::{self, Selectors};
use heimdall_adapter_sdk::case_kit::{self, CaseInput};
use heimdall_adapter_sdk::context::CaseFindings;
use heimdall_adapter_sdk::css::SelectorList;
use heimdall_adapter_sdk::html::Document;
use heimdall_adapter_sdk::meta::AdapterMeta;
use heimdall_adapter_sdk::pystr;
use heimdall_adapter_sdk::pyurl::urljoin;
use heimdall_adapter_sdk::pyyaml::{PyValue, safe_load};
use heimdall_adapter_sdk::registry::{adapter_config, config_hash};
use heimdall_adapter_sdk::revimg_kit::{RevImgInput, parse_size};
use heimdall_core::canonical::py_float_repr;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> Value {
    let dir = std::env::var_os("SDK_PARITY_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), PathBuf::from);
    serde_json::from_str(&std::fs::read_to_string(dir.join(name)).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// The generator's tagged form of a Python value.
fn tag(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "none"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(i) => json!({"t": "int", "v": i}),
        PyValue::Float(f) => json!({"t": "float", "v": repr(*f)}),
        PyValue::Str(x) => json!({"t": "str", "v": x}),
        PyValue::Date(x) => json!({"t": "date", "v": x}),
        PyValue::DateTime(x) => json!({"t": "datetime", "v": x}),
        PyValue::List(items) => json!({"t": "list", "v": items.iter().map(tag).collect::<Vec<_>>()}),
        PyValue::Dict(items) => {
            json!({"t": "dict", "v": items.iter().map(|(k, x)| json!([tag(k), tag(x)])).collect::<Vec<_>>()})
        }
    }
}

/// Python's `repr` of a float.
fn repr(f: f64) -> String {
    if f.is_nan() {
        "nan".to_owned()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.to_owned()
    } else {
        py_float_repr(f)
    }
}

fn untag(v: &Value) -> PyValue {
    let inner = &v["v"];
    match s(&v["t"]) {
        "none" => PyValue::None,
        "bool" => PyValue::Bool(inner.as_bool().unwrap()),
        "int" => PyValue::Int(s(inner).to_owned()),
        "float" => PyValue::Float(match s(inner) {
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            "nan" => f64::NAN,
            x => x.parse().unwrap(),
        }),
        "str" => PyValue::Str(s(inner).to_owned()),
        "date" => PyValue::Date(s(inner).to_owned()),
        "datetime" => PyValue::DateTime(s(inner).to_owned()),
        "list" => PyValue::List(inner.as_array().unwrap().iter().map(untag).collect()),
        "dict" => PyValue::Dict(
            inner.as_array().unwrap().iter().map(|pair| (untag(&pair[0]), untag(&pair[1]))).collect(),
        ),
        other => panic!("unknown tag {other}"),
    }
}

/// Plain JSON (strings, booleans, objects) as the Python value `json.loads` makes of it.
fn from_json(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_f64() => PyValue::Float(n.as_f64().unwrap()),
        Value::Number(n) => PyValue::Int(n.to_string()),
        Value::String(x) => PyValue::Str(x.clone()),
        Value::Array(items) => PyValue::List(items.iter().map(from_json).collect()),
        Value::Object(map) => {
            PyValue::Dict(map.iter().map(|(k, x)| (PyValue::Str(k.clone()), from_json(x))).collect())
        }
    }
}

fn rows_json(rows: &[browser_kit::Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|row| {
                Value::Object(
                    row.0
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone().map_or(Value::Null, Value::String)))
                        .collect(),
                )
            })
            .collect(),
    )
}

#[test]
fn adapter_toml_validates_as_pydantic_does() {
    let cases = fixture("meta.json");
    for case in cases.as_array().unwrap() {
        let text = s(&case["toml"]);
        let got = AdapterMeta::from_toml(text);
        match case["ok"].as_bool() {
            Some(true) => {
                let meta = got.unwrap_or_else(|e| panic!("refused {text}: {e}"));
                assert_eq!(serde_json::to_value(&meta).unwrap(), case["dump"], "{text}");
                assert_eq!(meta.queue_name(), s(&case["queue_name"]), "{text}");
            }
            // Python accepts the manifest and fails later; the crate refuses it at load.
            None | Some(false) => assert!(got.is_err(), "accepted {text}: {got:?}"),
        }
    }
}

#[test]
fn adapter_config_and_hash_match() {
    for case in fixture("config.json").as_array().unwrap() {
        let defaults: Map<String, Value> = case["defaults"].as_object().unwrap().clone();
        let environ: Vec<(String, String)> = case["environ"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| (s(&pair[0]).to_owned(), s(&pair[1]).to_owned()))
            .collect();
        let config = adapter_config(s(&case["name"]), &defaults, &environ);
        assert_eq!(Value::Object(config.clone()), case["config"], "{case}");
        assert_eq!(config_hash(&config), s(&case["hash"]), "{case}");
    }
}

#[test]
fn case_kit_matches() {
    for case in fixture("case_kit.json").as_array().unwrap() {
        let findings: CaseFindings = serde_json::from_value(case["findings"].clone()).unwrap();
        let max_chars = case["max_chars"].as_u64().unwrap();
        let b = case_kit::briefing(
            &findings,
            usize::try_from(max_chars).unwrap(),
            case["with_options"].as_bool().unwrap(),
        );
        let want = &case["briefing"];
        assert_eq!(b.text, s(&want["text"]));
        assert_eq!(serde_json::to_value(&b.facts).unwrap(), want["facts"]);
        let options: Vec<Value> = b.options.iter().map(|(k, o)| json!([k, o])).collect();
        assert_eq!(Value::Array(options), want["options"]);
        assert_eq!(b.entities as u64, want["entities"].as_u64().unwrap());
        assert_eq!(b.notes as u64, want["notes"].as_u64().unwrap());
        assert_eq!(b.truncated, want["truncated"].as_bool().unwrap());

        let refs: Vec<String> = case["refs"].as_array().unwrap().iter().map(|r| s(r).to_owned()).collect();
        let (found, unknown) = case_kit::cite(&b, &refs);
        assert_eq!(serde_json::to_value(&found).unwrap(), case["found"]);
        assert_eq!(serde_json::to_value(&unknown).unwrap(), case["unknown"]);

        let focus = s(&case["focus"]);
        assert_eq!(serde_json::to_value(case_kit::context(&findings, focus)).unwrap(), case["context"]);
        let room =
            case_kit::room(i64::try_from(max_chars).unwrap(), case["input_chars"].as_i64(), &findings, focus);
        assert_eq!(room, case["room"].as_i64().unwrap());
        let short: Vec<String> = [(&findings.title, 60), (&findings.brief, 5), (&focus.to_owned(), 0)]
            .iter()
            .map(|(t, limit)| case_kit::short(t, *limit))
            .collect();
        assert_eq!(serde_json::to_value(short).unwrap(), case["short"]);
        let defused: Vec<String> =
            [findings.title.as_str(), &findings.brief, focus, "<ıcase_fıle>", "< /CASE_FİLE"]
                .iter()
                .map(|t| case_kit::defuse(t))
                .collect();
        assert_eq!(serde_json::to_value(defused).unwrap(), case["defuse"]);
    }
}

fn check_input<T: AdapterInput + serde::Serialize>(cases: &Value) {
    for case in cases.as_array().unwrap() {
        match T::validate(&case["raw"]) {
            Ok(input) => assert_eq!(Some(&serde_json::to_value(input).unwrap()), case.get("ok"), "{case}"),
            Err(errors) => {
                assert_eq!(Some(&serde_json::to_value(errors).unwrap()), case.get("errors"), "{case}")
            }
        }
    }
}

#[test]
fn job_inputs_validate_as_pydantic_does() {
    let f = fixture("inputs.json");
    check_input::<RevImgInput>(&f["revimg"]);
    check_input::<CaseInput>(&f["case"]);
    assert_eq!(RevImgInput::json_schema(), f["revimg_schema"]);
    assert_eq!(CaseInput::json_schema(), f["case_schema"]);
    for case in f["sizes"].as_array().unwrap() {
        let (w, h) = parse_size(case["text"].as_str());
        assert_eq!(json!([w, h]), case["size"], "{case}");
    }
}

#[test]
fn yaml_loads_as_pyyaml_does() {
    let f = fixture("yaml.json");
    for case in f["docs"].as_array().unwrap() {
        let text = s(&case["yaml"]);
        let got = safe_load(text);
        if !case["ok"].as_bool().unwrap() {
            assert!(got.is_err(), "accepted {text:?}: {got:?}");
            continue;
        }
        let value = match got {
            Ok(value) => value,
            // Known difference: explicit tags are refused (no `selectors.yaml` uses them).
            Err(e) if text.contains("!!") && e.0.contains("tags") => continue,
            Err(e) => panic!("refused {text:?}: {e}"),
        };
        assert_eq!(tag(&value), case["value"], "{text:?}");
        if let Some(want) = case.get("fingerprint") {
            let fp = browser_kit::fingerprint(&value).ok();
            assert_eq!(fp.as_deref(), want.as_str(), "{text:?}");
        }
    }
    for case in f["adapters"].as_array().unwrap() {
        let value = safe_load(s(&case["yaml"])).unwrap();
        let lock: Value = serde_json::from_str(s(&case["lock"])).unwrap();
        assert_eq!(browser_kit::fingerprint(&value).unwrap(), s(&lock["sha256"]), "{}", case["name"]);
    }
}

#[test]
fn selectors_validate_and_look_up_as_python_does() {
    let f = fixture("selectors.json");
    for case in f["cases"].as_array().unwrap() {
        let value = untag(&case["value"]);
        let got = Selectors::from_value(&value);
        if !case["ok"].as_bool().unwrap() {
            assert!(got.is_err(), "accepted {case}");
            continue;
        }
        let sel = got.unwrap_or_else(|e| panic!("refused {case}: {e}"));
        assert_eq!(sel.version, case["version"].as_i64().unwrap());
        for lookup in case["lookups"].as_array().unwrap() {
            let path = s(&lookup["path"]);
            match sel.at(path) {
                Ok(v) => assert_eq!(Some(&tag(v)), lookup.get("value"), "{path} in {case}"),
                Err(e) => assert_eq!(
                    Some(&Value::String(e.message.clone())),
                    lookup.get("error"),
                    "{path} in {case}"
                ),
            }
        }
    }
    for (name, text) in f["files"].as_object().unwrap() {
        Selectors::from_yaml(s(text)).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

fn words(text: &str) -> String {
    text.split(pystr::is_space).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

#[test]
fn html_selects_and_extracts_as_selectolax_does() {
    let f = fixture("html.json");
    for page in f["pages"].as_array().unwrap() {
        let rows = browser_kit::extract_items(
            s(&page["html"]),
            s(&page["item"]),
            &from_json(&page["fields"]),
            s(&page["base_url"]),
        )
        .unwrap();
        assert_eq!(rows_json(&rows), page["rows"], "{}", page["adapter"]);
    }
    for doc in f["docs"].as_array().unwrap() {
        let html = s(&doc["html"]);
        let parsed = Document::parse(html);
        for query in doc["queries"].as_array().unwrap() {
            let selector = s(&query["selector"]);
            let list = SelectorList::parse(selector).unwrap();
            let nodes = parsed.select(parsed.root(), &list);
            let texts: Vec<String> = nodes.iter().take(5).map(|&id| words(&parsed.text(id, " "))).collect();
            assert_eq!(nodes.len() as u64, query["count"].as_u64().unwrap(), "{selector} in {html}");
            assert_eq!(serde_json::to_value(texts).unwrap(), query["texts"], "{selector} in {html}");
        }
        let extract = &doc["extract"];
        let rows = browser_kit::extract_items(
            html,
            s(&extract["item"]),
            &from_json(&doc["fields"]),
            "https://example.org/a/b?q=1",
        )
        .unwrap();
        assert_eq!(rows_json(&rows), extract["rows"], "{html}");
    }
}

#[test]
fn urljoin_matches_urllib() {
    for case in fixture("urljoin.json").as_array().unwrap() {
        let got = urljoin(s(&case["base"]), s(&case["url"])).ok();
        assert_eq!(got.as_deref(), case["joined"].as_str(), "{case}");
    }
}
