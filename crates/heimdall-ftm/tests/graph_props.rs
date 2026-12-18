//! 03 §3/§5 statement values (GRAPH-002). Port of `backend/tests/unit/test_graph_props.py`; the
//! test names are the Python ones. Its tests of derived edges and of the fake context belong to
//! the crates that own those (`heimdall-graph`, `heimdall-adapter-sdk`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use heimdall_ftm::props::{Props, caption, clean_props, pivot_forms};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn props(given: Value) -> Props {
    let mut props = Props::new();
    for (name, value) in given.as_object().unwrap() {
        props.set_json(name, value);
    }
    props
}

type ByProp = BTreeMap<String, Vec<(String, Option<String>)>>;

fn by_prop(schema: &str, given: Value) -> ByProp {
    let mut out = ByProp::new();
    for v in clean_props(schema, &props(given), None).unwrap() {
        out.entry(v.prop).or_default().push((v.value, v.value_norm));
    }
    out
}

fn pair(value: &str, norm: &str) -> Vec<(String, Option<String>)> {
    vec![(value.to_owned(), Some(norm.to_owned()))]
}

#[test]
fn graph002_values_are_cleaned_by_type_and_get_pivot_forms() {
    let got = by_prop(
        "Person",
        json!({
            "name": ["  Jane   Doe ", "Jane Doe"],
            "email": "Jane.Doe+osint@Example.COM",
            "birthDate": "1990-1-2",
            "website": "https://Example.com/about/?utm_source=x#top",
            "description": "Long free text is no pivot",
        }),
    );
    assert_eq!(got["name"], pair("Jane Doe", "jane doe")); // duplicates collapse after cleaning
    assert_eq!(got["email"], pair("Jane.Doe+osint@example.com", "jane.doe+osint@example.com"));
    assert_eq!(got["birthDate"], pair("1990-01-02", "1990-01-02"));
    assert_eq!(got["website"][0].1.as_deref(), Some("https://example.com/about"));
    assert_eq!(got["description"], vec![("Long free text is no pivot".to_owned(), None)]);
}

#[test]
fn graph002_strong_identifier_props_use_their_03_rule() {
    let domain = by_prop("HdDomain", json!({"name": "WWW.Example.COM."}));
    assert_eq!(domain["name"], pair("WWW.Example.COM.", "www.example.com"));
    let account = by_prop("UserAccount", json!({"service": "GitHub", "username": "@JohnDoe"}));
    assert_eq!(account["username"], pair("@JohnDoe", "johndoe"));
}

#[test]
fn graph002_national_phone_numbers_use_the_entity_country() {
    // The country is read first wherever it stands in the props.
    let mut given = Props::new();
    given.set("phone", ["020 7946 0018"]).set("country", ["gb"]);
    let phone = clean_props("Person", &given, None).unwrap().into_iter().find(|v| v.prop == "phone").unwrap();
    assert_eq!((phone.value.as_str(), phone.value_norm.as_deref()), ("+442079460018", Some("+442079460018")));
}

#[test]
fn graph002_bad_props_raise_instead_of_being_dropped() {
    for (schema, given, message) in [
        ("Nope", json!({"name": "x"}), "no such schema"),
        ("Thing", json!({"name": "x"}), "abstract"),
        ("Person", json!({"shoeSize": "44"}), "no property"),
        ("Person", json!({"birthDate": "not a date"}), "not a valid date"),
        ("Person", json!({"email": "not an email"}), "not a valid email"),
        ("Person", json!({"ownershipOwner": "hd-x"}), "reverse property"),
    ] {
        let error = clean_props(schema, &props(given), None).unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
}

#[test]
fn ai001_on_invalid_skips_bad_values_and_reports_them() {
    let mut seen = Vec::new();
    let mut given = Props::new();
    given.set("name", [" Ann Lee "]).set("email", ["not an email", "ann@example.com"]).set("colour", ["red"]);
    let values = clean_props("Person", &given, Some(&mut |message| seen.push(message))).unwrap();
    let got: Vec<(&str, &str, &str)> =
        values.iter().map(|v| (v.prop.as_str(), v.value.as_str(), v.raw.as_str())).collect();
    assert_eq!(got, [("name", "Ann Lee", "Ann Lee"), ("email", "ann@example.com", "ann@example.com")]);
    assert_eq!(seen.len(), 2);
    assert!(seen[0].contains("not a valid email") && seen[1].contains("no property 'colour'"), "{seen:?}");
}

#[test]
fn graph_pivot_forms_cover_each_rule_that_accepts_the_value() {
    assert!(pivot_forms(" Foo@Example.COM ").contains(&"foo@example.com".to_owned()));
    assert!(pivot_forms("@JohnDoe").contains(&"johndoe".to_owned()));
    assert!(pivot_forms("::ffff:1.2.3.4").contains(&"1.2.3.4".to_owned()));
    assert!(pivot_forms("   ").is_empty());
}

#[test]
fn graph_caption_follows_ftm() {
    assert_eq!(caption("Person", &[("name", "Jane Doe"), ("email", "j@example.com")]).unwrap(), "Jane Doe");
    // Of several names FtM shows the one rigour picks; without a caption value, the schema label.
    let names =
        [("name", "ACME LTD"), ("name", "Acme Ltd"), ("name", "Acme Ltd."), ("email", "a@example.com")];
    assert_eq!(caption("Company", &names).unwrap(), "Acme Ltd");
    assert_eq!(caption("Person", &[("birthDate", "1990")]).unwrap(), "Person");
}

#[test]
fn graph002_values_given_as_numbers_are_held_as_python_prints_them() {
    let got = by_prop("Person", json!({"name": ["Jane", null, 7, 1.5, true, "  "], "birthDate": 1990}));
    let names: Vec<&str> = got["name"].iter().map(|(value, _)| value.as_str()).collect();
    assert_eq!(names, ["Jane", "7", "1.5", "True"]);
    assert_eq!(got["birthDate"], pair("1990", "1990"));
}
