//! INV-009: `phone` answers as libphonenumber does (the Python `phonenumbers` package; cases written by
//! `scripts/phone_data.py`) for the example numbers of every region and type, and for changed ones.
#![allow(clippy::unwrap_used)]

use heimdall_ftm::phone::{LengthProblem, Number, NumberType, is_region, parse};
use serde_json::{Value, json};

fn type_name(kind: Option<NumberType>) -> &'static str {
    match kind {
        None => "UNKNOWN",
        Some(NumberType::FixedLine) => "FIXED_LINE",
        Some(NumberType::Mobile) => "MOBILE",
        Some(NumberType::FixedLineOrMobile) => "FIXED_LINE_OR_MOBILE",
        Some(NumberType::TollFree) => "TOLL_FREE",
        Some(NumberType::PremiumRate) => "PREMIUM_RATE",
        Some(NumberType::SharedCost) => "SHARED_COST",
        Some(NumberType::Voip) => "VOIP",
        Some(NumberType::PersonalNumber) => "PERSONAL_NUMBER",
        Some(NumberType::Pager) => "PAGER",
        Some(NumberType::Uan) => "UAN",
        Some(NumberType::Voicemail) => "VOICEMAIL",
    }
}

fn answer(number: &Number) -> Value {
    json!({
        "calling_code": number.country_code(),
        "national_number": number.national_number(),
        "extension": number.extension(),
        "region": number.region(),
        "type": type_name(number.number_type()),
        "length": match number.length_problem() {
            None => "IS_POSSIBLE",
            Some(LengthProblem::LocalOnly) => "IS_POSSIBLE_LOCAL_ONLY",
            Some(LengthProblem::TooShort) => "TOO_SHORT",
            Some(LengthProblem::TooLong) => "TOO_LONG",
            Some(LengthProblem::Invalid) => "INVALID_LENGTH",
        },
        "valid": number.is_valid(),
        "e164": number.e164(),
        "international": number.international(),
        "national": number.national(),
    })
}

#[test]
fn inv009_numbers_are_read_and_written_as_libphonenumber_does() {
    let path = std::env::var("PHONE_CASES")
        .unwrap_or_else(|_| format!("{}/tests/fixtures/phone_plans.json", env!("CARGO_MANIFEST_DIR")));
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(cases.len() > 2000);
    let mut wrong = Vec::new();
    for case in &cases {
        let text = case["text"].as_str().unwrap();
        let mut expected = case["answer"].clone();
        // The library calls a number of no country region "001"; here it has none.
        if expected["region"] == "001" {
            expected["region"] = Value::Null;
        }
        let got = parse(text, case["region"].as_str()).map_or(Value::Null, |n| answer(&n));
        if got != expected {
            wrong.push(format!("{text} ({}):\n  got      {got}\n  expected {expected}", case["region"]));
        }
    }
    let shown = wrong.iter().take(10).cloned().collect::<Vec<_>>().join("\n");
    assert!(wrong.is_empty(), "{} of {} differ\n{shown}", wrong.len(), cases.len());
}

#[test]
fn inv009_a_calling_code_names_its_regions() {
    let of = |text| parse(text, None).unwrap().regions_of_country_code().collect::<Vec<_>>();
    assert_eq!(of("+7 999 000 00 00"), ["RU", "KZ"]);
    assert_eq!(of("+1 202 555 0123")[0], "US");
    assert!(of("+800 1234 5678").is_empty());
    assert!(is_region("GB") && !is_region("gb") && !is_region("001") && !is_region("ZZ"));
}
