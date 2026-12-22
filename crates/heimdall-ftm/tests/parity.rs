//! Parity with the Python reference (docs/08 §8): the fixtures under `tests/fixtures/` were written
//! by `scripts/rust_parity/ftm_fixtures.py` from `followthemoney` and `heimdall.graph`, and this
//! crate must give the same answers. `FTM_PARITY_DIR` points the same tests at a generated set
//! (`ftm_fixtures.py --fuzz N --out DIR`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use heimdall_ftm::identity::{self, IdentityError};
use heimdall_ftm::model::model;
use heimdall_ftm::normalize as n;
use heimdall_ftm::props::{Props, clean_props};
use heimdall_ftm::types::PropertyType;
use serde_json::Value;

/// Properties of the extension schemata that Python never had.
const WITHOUT_REFERENCE: [&str; 1] = ["HdGeolocation:timeRange"];

/// The case every entity id in the fixtures was made in.
const CASE: &str = "01JCASEA0000000000000000AA";

fn fixture(name: &str) -> Option<Value> {
    let dir = std::env::var("FTM_PARITY_DIR")
        .map_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures"), PathBuf::from);
    let path = dir.join(name);
    if !path.exists() && std::env::var("FTM_PARITY_DIR").is_ok() {
        return None; // the generated set has no model fixture
    }
    Some(serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap())
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

#[test]
fn graph_model_is_generated_as_followthemoney_generates_it() {
    let Some(expected) = fixture("model.json") else { return };
    let model = model();
    let order: Vec<&str> = model.schemata().map(|s| s.name.as_str()).collect();
    assert_eq!(order, strings(&expected["order"]));
    assert_eq!(model.extension_schemata(), strings(&expected["extension_schemata"]));
    assert_eq!(model.edge_schemata(), strings(&expected["edge_schemata"]));

    for (name, want) in expected["schemata"].as_object().unwrap() {
        let schema = model.get(name).unwrap_or_else(|| panic!("missing schema {name}"));
        let got = serde_json::json!({
            "label": schema.label,
            "plural": schema.plural,
            "abstract": schema.is_abstract,
            "hidden": schema.hidden,
            "generated": schema.generated,
            "matchable": schema.matchable,
            "deprecated": schema.deprecated,
            "featured": schema.featured,
            "required": schema.required,
            "caption": schema.caption,
            "extends": schema.extends,
            "schemata": schema.schemata,
            "descendants": schema.descendants,
            "edge": schema.edge,
            "edge_source": schema.edge_source,
            "edge_target": schema.edge_target,
            "edge_directed": schema.edge_directed,
            "edge_caption": schema.edge_caption,
            "edge_label": schema.edge_label,
            "temporal_start": schema.temporal_start,
            "temporal_end": schema.temporal_end,
            "properties": schema.properties().filter(|p| !WITHOUT_REFERENCE.contains(&p.qname.as_str())).map(|p| (p.name.clone(), p.qname.clone())).collect::<BTreeMap<_, _>>(),
        });
        assert_eq!(&got, want, "schema {name}");
    }

    let properties = expected["properties"].as_object().unwrap();
    for (qname, want) in properties {
        let prop = model.get_qname(qname).unwrap_or_else(|| panic!("missing property {qname}"));
        let got = serde_json::json!({
            "label": prop.label,
            "type": prop.prop_type.name(),
            "stub": prop.stub,
            "matchable": prop.matchable,
            "hidden": prop.hidden,
            "deprecated": prop.deprecated,
            "max_length": prop.max_length,
            "format": prop.format,
            "range": prop.range,
            "reverse": prop.reverse,
        });
        assert_eq!(&got, want, "property {qname}");
    }
    let known: usize =
        model.schemata().flat_map(|s| s.properties()).filter(|p| properties.contains_key(&p.qname)).count();
    let all = model.schemata().map(|s| s.properties().count()).sum::<usize>();
    assert_eq!(known + WITHOUT_REFERENCE.len(), all);

    for case in expected["common_schema"].as_array().unwrap() {
        let (left, right) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
        let got = model.common_schema(left, right).ok().map(|s| s.name.as_str());
        assert_eq!(got, case[2].as_str(), "common_schema({left}, {right})");
    }
}

/// What the Python side answered: `Some(value)` for `{"ok": value}`, `None` for `{"ok": null}` or
/// an error it raised on purpose.
fn expected_text(result: &Value) -> Option<String> {
    result.get("ok").and_then(Value::as_str).map(str::to_owned)
}

/// Python raised an exception the code didn't mean to raise (`{"crash": type}`). The port has no
/// crash to copy: it answers with a value or an ordinary error, and the test only runs the input.
fn crashed(result: &Value) -> bool {
    result.get("crash").is_some()
}

/// Inputs where the port is known to answer differently, so a generated run stays readable. Each
/// is listed in the crate's README under "Differences from the Python reference".
fn known_difference(kind: &str, text: &str) -> bool {
    match kind {
        // Python's e-mail header parser rewrites comments, quoted strings and encoded words.
        "mimetype" => text.contains(['(', ')', '"', '\\']) || text.contains("=?"),
        _ => false,
    }
}

/// Fails with every difference at once, which is what a fuzz run needs.
fn assert_no_differences(what: &str, differences: &[String]) {
    assert!(
        differences.is_empty(),
        "{what}: {} differences\n{}",
        differences.len(),
        differences[..differences.len().min(40)].join("\n")
    );
}

#[test]
fn property_types_clean_values_as_followthemoney_cleans_them() {
    let Some(expected) = fixture("types.json") else { return };
    let mut differences = Vec::new();
    let mut seen = 0;
    for (name, cases) in expected.as_object().unwrap() {
        let prop_type = PropertyType::from_name(name).unwrap_or_else(|| panic!("unknown type {name}"));
        for case in cases.as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            seen += 1;
            let got = prop_type.clean(text);
            if crashed(&case[1]) || known_difference(name, text) {
                continue;
            }
            let want = expected_text(&case[1]);
            if got != want {
                differences.push(format!("{name} {text:?}: python {want:?}, rust {got:?}"));
            }
        }
    }
    assert!(seen > 0);
    assert_no_differences("type cleaning", &differences);
}

/// A rule's answer in the fixture's shape: `{"ok": value}` or `{"error": "normalization"}`.
fn outcome<T: serde::Serialize>(result: Result<T, n::NormalizationError>) -> Value {
    match result {
        Ok(value) => serde_json::json!({ "ok": value }),
        Err(_) => serde_json::json!({ "error": "normalization" }),
    }
}

#[test]
fn identifiers_normalise_as_the_python_rules_normalise_them() {
    let Some(expected) = fixture("normalize.json") else { return };
    type Rule = fn(&str) -> Value;
    let rules: [(&str, Rule); 18] = [
        ("canonical_url", |v| serde_json::json!({ "ok": n::canonical_url(v) })),
        ("email", |v| outcome(n::email(v))),
        ("email_canonical", |v| outcome(n::email_canonical(v))),
        ("domain", |v| outcome(n::domain(v))),
        ("registrable_domain", |v| outcome(n::registrable_domain(v))),
        ("icann_registered_domain", |v| outcome(n::icann_registered_domain(v))),
        ("ip", |v| outcome(n::ip(v))),
        ("username", |v| outcome(n::username(v))),
        ("username_canonical", |v| outcome(n::username_canonical(v))),
        ("imo", |v| outcome(n::imo(v))),
        ("mmsi", |v| outcome(n::mmsi(v))),
        ("icao24", |v| outcome(n::icao24(v))),
        ("lei", |v| outcome(n::lei(v))),
        ("jurisdiction", |v| outcome(n::jurisdiction(v))),
        ("registration_number", |v| outcome(n::registration_number(v))),
        ("sha256_hex", |v| outcome(n::sha256_hex(v))),
        ("onion", |v| outcome(n::onion(v))),
        ("platform", |v| outcome(n::platform(v))),
    ];
    let mut differences = Vec::new();
    let mut rules_seen = 1; // phone, below
    for (name, rule) in rules {
        let Some(cases) = expected.get(name) else { continue };
        rules_seen += 1;
        for case in cases.as_array().unwrap() {
            let text = case[0].as_str().unwrap();
            let got = rule(text);
            if !crashed(&case[1]) && got != case[1] {
                differences.push(format!("{name} {text:?}: python {}, rust {got}", case[1]));
            }
        }
    }
    for case in expected["phone"].as_array().unwrap() {
        let (text, region) = (case[0].as_str().unwrap(), case[1].as_str());
        let got = outcome(n::phone(text, region));
        if !crashed(&case[2]) && got != case[2] {
            differences.push(format!("phone {text:?} in {region:?}: python {}, rust {got}", case[2]));
        }
    }
    assert_eq!(rules_seen, expected.as_object().unwrap().len(), "a rule in the fixture has no test");
    assert_no_differences("normalisation", &differences);
}

#[test]
fn names_are_picked_as_rigour_picks_them() {
    let Some(expected) = fixture("pick_name.json") else { return };
    let mut differences = Vec::new();
    for case in expected.as_array().unwrap() {
        let names = strings(&case[0]);
        let got = heimdall_ftm::names::pick_name(&names);
        if got.as_deref() != case[1].as_str() {
            differences.push(format!("{names:?}: python {}, rust {got:?}", case[1]));
        }
    }
    assert_no_differences("pick_name", &differences);
}

fn props_of(pairs: &Value) -> Props {
    let mut props = Props::new();
    for pair in pairs.as_array().unwrap() {
        props.set_json(pair[0].as_str().unwrap(), &pair[1]);
    }
    props
}

#[test]
fn props_are_cleaned_as_the_python_code_cleans_them() {
    let Some(expected) = fixture("props.json") else { return };
    let mut differences = Vec::new();
    for case in expected["clean_props"].as_array().unwrap() {
        let schema = case["schema"].as_str().unwrap();
        let props = props_of(&case["props"]);
        let mut reported = Vec::new();
        let mut report = |message: String| reported.push(message);
        let on_invalid: Option<&mut dyn FnMut(String)> =
            if case["collect"].as_bool().unwrap() { Some(&mut report) } else { None };
        let got = match clean_props(schema, &props, on_invalid) {
            Ok(values) => serde_json::json!({ "ok": values
                .iter()
                .map(|v| serde_json::json!([v.prop, v.prop_type.name(), v.value, v.value_norm, v.raw]))
                .collect::<Vec<_>>() }),
            Err(error) => serde_json::json!({ "error": "invalid", "message": error.0 }),
        };
        if crashed(&case["result"]) || phone_with_several_countries(&case["result"]) {
            continue;
        }
        if got != case["result"] || serde_json::json!(reported) != case["invalid"] {
            differences.push(format!(
                "{schema} {}:\n  python {} {}\n  rust   {got} {reported:?}",
                case["props"], case["result"], case["invalid"]
            ));
        }
    }
    for case in expected["caption"].as_array().unwrap() {
        let schema = case[0].as_str().unwrap();
        let values: Vec<(String, String)> = case[1]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| (v[0].as_str().unwrap().to_owned(), v[1].as_str().unwrap().to_owned()))
            .collect();
        let got = heimdall_ftm::props::caption(schema, &values).ok();
        if !crashed(&case[2]) && got != expected_text(&case[2]) {
            differences.push(format!("caption {schema} {}: python {}, rust {got:?}", case[1], case[2]));
        }
    }
    for case in expected["pivot_forms"].as_array().unwrap() {
        let value = case[0].as_str().unwrap();
        let got = heimdall_ftm::props::pivot_forms(value);
        if !crashed(&case[1]) && serde_json::json!({ "ok": got }) != case[1] {
            differences.push(format!("pivot_forms {value:?}: python {}, rust {got:?}", case[1]));
        }
    }
    assert_no_differences("props", &differences);
}

/// Python reads a national phone number in whichever of the entity's countries its set happens to
/// yield first, which changes from run to run; the port takes the first in order. A result with a
/// phone value and two or more countries can't be compared.
fn phone_with_several_countries(result: &Value) -> bool {
    let Some(values) = result.get("ok").and_then(Value::as_array) else { return false };
    let of_type = |name: &str| values.iter().filter(|v| v[1] == name).count();
    of_type("phone") > 0 && of_type("country") > 1
}

#[test]
fn entity_ids_and_fingerprints_match_the_python_ones() {
    let Some(expected) = fixture("identity.json") else { return };
    fn outcome<T: serde::Serialize>(result: Result<T, IdentityError>) -> Value {
        match result {
            Ok(value) => serde_json::json!({ "ok": value }),
            Err(IdentityError::UnknownSchema(_)) => serde_json::json!({ "error": "key" }),
            Err(IdentityError::Normalization(_)) => serde_json::json!({ "error": "normalization" }),
        }
    }
    let mut differences = Vec::new();
    for case in expected.as_array().unwrap() {
        let schema = case["schema"].as_str().unwrap();
        let props = props_of(&case["props"]);
        let entity = identity::entity_id(CASE, schema, &props).map(|id| match id.strip_prefix("hd-u-") {
            Some(ulid) if ulid.len() == 26 => "hd-u-".to_owned(), // a fresh ULID each time
            _ => id,
        });
        let got = [
            ("strong_key", outcome(identity::strong_key(schema, &props))),
            ("entity_id", outcome(entity)),
            ("fingerprint", outcome(identity::fingerprint(schema, &props))),
        ];
        for (what, got) in got {
            if !crashed(&case[what]) && got != case[what] {
                differences
                    .push(format!("{what} {schema} {}: python {}, rust {got}", case["props"], case[what]));
            }
        }
    }
    assert_no_differences("identity", &differences);
}
