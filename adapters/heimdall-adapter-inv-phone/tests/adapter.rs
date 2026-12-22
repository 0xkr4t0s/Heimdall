//! `inv_phone` (INV-009): what a number gives, what is refused, and a run. How numbers are read and
//! formatted is held to libphonenumber in `heimdall-ftm` (`tests/phone.rs`).
#![allow(clippy::unwrap_used)]

use heimdall_adapter_inv_phone::{PhoneInput, PhoneNumber, adapter, describe, message};
use heimdall_adapter_sdk::testing::FakeContext;
use heimdall_adapter_sdk::{Adapter, AdapterInput};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn look_up(raw: Value) -> PhoneNumber {
    describe(&PhoneInput::validate(&raw).unwrap())
}

fn number(phone: &str) -> PhoneNumber {
    look_up(json!({"phone": phone}))
}

fn texts(found: &PhoneNumber) -> Vec<&str> {
    found.variants.iter().map(|v| v.text.as_str()).collect()
}

fn refusal(raw: Value) -> (String, String) {
    let errors = PhoneInput::validate(&raw).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    (serde_json::to_string(&errors[0].loc).unwrap(), errors[0].msg.clone())
}

#[test]
fn inv009_a_number_gives_country_line_type_and_the_ways_it_is_written() {
    let found = number("+44 20 7946 0018");
    assert_eq!(found.e164, "+442079460018");
    assert_eq!(
        (found.country.as_deref(), found.country_name.as_deref()),
        (Some("GB"), Some("United Kingdom"))
    );
    assert_eq!((found.line_type, found.valid, found.problem), (Some("fixed_line"), true, None));
    assert_eq!(
        texts(&found),
        [
            "+442079460018",
            "+44 20 7946 0018",
            "020 7946 0018",
            "02079460018",
            "020-7946-0018",
            "+44 (0)20 7946 0018",
            "020.7946.0018",
            "+44-20-7946-0018",
            "+44.20.7946.0018",
            "442079460018",
            "00442079460018",
        ]
    );
    assert_eq!(
        found.search_query,
        "\"+442079460018\" OR \"+44 20 7946 0018\" OR \"020 7946 0018\" OR \"02079460018\" OR \
         \"020-7946-0018\" OR \"+44 (0)20 7946 0018\""
    );
}

#[test]
fn inv009_plans_without_a_trunk_zero_have_no_zero_in_brackets() {
    let us = number("+1 202 555 0123");
    assert_eq!((us.country.as_deref(), us.line_type), (Some("US"), Some("fixed_line_or_mobile")));
    assert!(texts(&us).starts_with(&["+12025550123", "+1 202-555-0123", "(202) 555-0123", "2025550123"]));
    assert!(texts(&us).contains(&"202.555.0123") && texts(&us).contains(&"202 555 0123"));
    // Italy's 0 is part of the number and is dialled from abroad too.
    let rome = number("+39 06 6982 1234");
    assert_eq!(rome.e164, "+390669821234");
    assert!(us.variants.iter().chain(&rome.variants).all(|v| !v.text.contains("(0)")), "{rome:?}");
}

#[test]
fn inv009_the_country_reads_a_number_written_as_dialled_at_home() {
    for country in ["GB", "gb", "United Kingdom"] {
        let found = look_up(json!({"phone": "07400 123456", "country": country}));
        assert_eq!((found.e164.as_str(), found.line_type), ("+447400123456", Some("mobile")), "{country}");
    }
    // `+` settles the country, whatever was given.
    let found = look_up(json!({"phone": "+33 6 12 34 56 78", "country": "GB"}));
    assert_eq!((found.country.as_deref(), found.searched.as_str()), (Some("FR"), "+33 6 12 34 56 78"));
    assert_eq!(number("0033 6 12 34 56 78").e164, "+33612345678");
    assert_eq!(number("+44 20 7946 0018 ext. 12").extension.as_deref(), Some("12"));
}

#[test]
fn inv009_a_number_the_plan_does_not_have_says_why() {
    assert_eq!(number("+44 20 7946").problem, Some("too short, or its area code is missing"));
    let short = number("+44 207");
    assert_eq!((short.valid, short.line_type, short.problem), (false, None, Some("too short")));
    assert_eq!(number("+44 20 7946 0018 0018").problem, Some("too long"));
    let unused = number("+1 200 555 0123");
    assert_eq!(unused.problem, Some("the numbering plan has no such number"));
    assert_eq!((unused.country.as_deref(), unused.possible_countries[0].as_str()), (None, "United States"));
    assert!(message(&unused).contains("country unclear (+1)"), "{}", message(&unused));
    // A number of no country.
    let free = number("+800 1234 5678");
    assert_eq!((free.country.as_deref(), free.possible_countries.len()), (None, 0));
    assert_eq!(message(&free), "+80012345678: no country, toll free");
}

#[test]
fn input_is_refused_when_no_number_can_be_read() {
    let (loc, msg) = refusal(json!({"phone": "020 7946 0018"}));
    assert_eq!(loc, r#"["phone"]"#);
    assert!(msg.contains("give its country"), "{msg}");
    assert_eq!(refusal(json!({"phone": "+999 1"})).1, "Not readable as a phone number");
    assert_eq!(refusal(json!({"phone": " "})).1, "Field required");
    assert_eq!(refusal(json!({"phone": 5})).1, "Input should be a valid string");
    assert_eq!(refusal(json!({"phone": "+".repeat(251)})).0, r#"["phone"]"#);
    assert_eq!(refusal(json!({"phone": "+442079460018", "country": "Atlantis"})).0, r#"["country"]"#);
    assert!(PhoneInput::validate(&json!([])).is_err());
}

#[test]
fn a_stored_input_runs_again() {
    let input = PhoneInput::validate(&json!({"phone": " 020  7946 0018 ", "country": "uk"})).unwrap();
    let dump = input.dump().unwrap();
    assert_eq!(dump, json!({"phone": "020 7946 0018", "country": "GB"}));
    assert_eq!(PhoneInput::validate(&dump).unwrap(), input);
}

#[tokio::test]
async fn inv009_a_run_gives_one_result_and_touches_nothing_else() {
    let ctx = FakeContext::new(&adapter());
    let input = PhoneInput::validate(&json!({"phone": "+44 20 7946 0018"})).unwrap();
    assert!(!adapter().noisy(&input));
    let summary = adapter().run(&ctx, input).await.unwrap();
    assert_eq!(summary.message, "+442079460018: United Kingdom, fixed line");
    assert_eq!((summary.results, summary.evidence), (1, 0));
    let results = ctx.results();
    assert_eq!((results.len(), &results[0]["country"]), (1, &json!("GB")));
    assert!(ctx.captures().is_empty() && ctx.entities().is_empty());
}
