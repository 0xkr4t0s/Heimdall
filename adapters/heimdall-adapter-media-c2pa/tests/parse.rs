//! Reports as real files don't show them here: older claims, time stamps, odd types, loops.
#![allow(clippy::unwrap_used)]

use heimdall_adapter_media_c2pa::parse::read;
use heimdall_adapter_media_c2pa::{ReportError, Status};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn report(state: &str, manifests: Value, results: Value) -> Value {
    json!({
        "found": true,
        "state": state,
        "store": {"active_manifest": "a", "manifests": manifests, "validation_results": results},
    })
}

#[test]
fn mv017_a_version_1_claim_with_a_time_stamp() {
    let manifests = json!({"a": {
        "claim_generator": "Old_App/1.0 c2pa-rs/0.7",
        "signature_info": {
            "issuer": "Example Inc", "time": "2024-05-01T08:00:00+00:00", "revocation_status": false,
        },
        "assertions": [
            {"label": "c2pa.actions", "data": {"actions": [
                {"action": "c2pa.color_adjustments", "softwareAgent": "Old App 1.0", "description": "Brightness"},
            ]}},
            {"label": "stds.schema-org.CreativeWork", "data": {"actions": [{"action": "not an action"}]}},
        ],
    }});
    let trusted = json!({"activeManifest": {"success": [{"code": "timeStamp.trusted"}]}});
    let reading = read(&report("trusted", manifests.clone(), trusted)).unwrap();
    let manifest = &reading.manifests[0];
    assert_eq!(manifest.generator.as_deref(), Some("Old_App/1.0 c2pa-rs/0.7"));
    let signer = manifest.signer.as_ref().unwrap();
    assert_eq!((signer.name.as_deref(), signer.organization.as_deref()), (None, Some("Example Inc")));
    assert_eq!((signer.time_trusted, signer.revoked), (Some(true), Some(false)));
    assert_eq!(manifest.actions.len(), 1);
    assert_eq!(manifest.actions[0].software.as_deref(), Some("Old App 1.0"));
    assert_eq!(manifest.actions[0].description.as_deref(), Some("Brightness"));
    // Revocation was looked at, so the result doesn't say it wasn't.
    assert!(!reading.meaning.contains("revoked"));
    let reading = read(&report("valid", manifests, json!({}))).unwrap();
    assert_eq!(reading.manifests[0].signer.as_ref().unwrap().time_trusted, Some(false));
}

#[test]
fn manifests_that_name_each_other_are_read_once_and_nearest_first() {
    let ingredient = |label: &str| json!({"active_manifest": label});
    let manifests = json!({
        "a": {"ingredients": [ingredient("b"), ingredient("c"), ingredient("missing")]},
        "b": {"ingredients": [ingredient("d"), ingredient("a")]},
        "c": {"ingredients": [ingredient("d")]},
        "d": {},
        "unrelated": {},
    });
    let reading = read(&report("valid", manifests, json!({}))).unwrap();
    let labels: Vec<&str> = reading.manifests.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(labels, ["a", "b", "c", "d"]);
}

#[test]
fn mv017_failures_of_the_file_and_its_ingredients_are_listed_once() {
    let failed = |code: &str| json!({"code": code, "explanation": "why", "url": "self#x"});
    let results = json!({
        "activeManifest": {"failure": [failed("claimSignature.outsideValidity")]},
        "ingredientDeltas": [
            {"validationDeltas": {"failure": [failed("claimSignature.outsideValidity"), failed("claim.missing")]}},
        ],
    });
    let reading = read(&report("invalid", json!({"a": {}}), results)).unwrap();
    let codes: Vec<&str> = reading.problems.iter().map(|p| p.code.as_str()).collect();
    assert_eq!(codes, ["claimSignature.outsideValidity", "claim.missing"]);
    // Nothing says the file was changed, so the result doesn't either.
    assert!(reading.meaning.contains("failed their checks") && !reading.meaning.contains("changed"));
}

#[test]
fn mv017_what_an_older_manifest_recorded_against_its_original_is_kept() {
    let with = |codes: &[&str]| {
        let checks: Vec<Value> = codes.iter().map(|c| json!({"code": c})).collect();
        let manifests = json!({"a": {"ingredients": [{"title": "o.jpg", "validation_status": checks}]}});
        read(&report("valid", manifests, json!({}))).unwrap()
    };
    let reading =
        with(&["claimSignature.validated", "assertion.hashedURI.match", "assertion.bmffHash.mismatch"]);
    let codes: Vec<&str> =
        reading.manifests[0].ingredients[0].problems.iter().map(|p| p.code.as_str()).collect();
    assert_eq!(codes, ["assertion.bmffHash.mismatch"]);
    assert!(reading.broken_ingredient && reading.meaning.contains("had already failed"));
    // An unknown signer is named and is no reason to doubt the file.
    let reading = with(&["signingCredential.untrusted"]);
    assert_eq!(reading.manifests[0].ingredients[0].problems.len(), 1);
    assert!(!reading.broken_ingredient && !reading.meaning.contains("had already failed"));
}

#[test]
fn parts_of_an_odd_type_are_left_out() {
    let manifests = json!({"a": {
        "title": 7, "claim_generator_info": {"name": "x"}, "signature_info": "none", "ingredients": [1, null],
        "assertions": [
            null, {"label": 1}, {"label": "c2pa.actions", "data": []},
            {"label": "c2pa.actions.v2", "data": {"actions": [
                1, {"action": null}, {"action": "c2pa.edited", "softwareAgent": 3, "digitalSourceType": "", "when": 5},
            ]}},
        ],
    }});
    let results = json!({"activeManifest": {"failure": [1, {"code": 2}]}, "ingredientDeltas": "x"});
    let reading = read(&report("invalid", manifests, results)).unwrap();
    let manifest = &reading.manifests[0];
    assert!(manifest.title.is_none() && manifest.generator.is_none() && manifest.signer.is_none());
    assert_eq!(manifest.actions.len(), 1);
    assert!(manifest.actions[0].software.is_none() && manifest.actions[0].source_type.is_none());
    assert!(reading.problems.is_empty() && !reading.ai_claimed);
}

#[test]
fn an_unreadable_manifest_says_why_and_proves_nothing() {
    let reading = read(&json!({"found": false, "reason": "unreadable", "message": "bad claim"})).unwrap();
    assert_eq!(reading.status, Status::Unreadable);
    assert!(reading.meaning.contains("(bad claim)") && reading.meaning.contains("proves nothing"));
}

#[test]
fn what_is_not_a_report_is_refused() {
    let odd = [
        json!(null),
        json!({}),
        json!({"found": false}),
        json!({"found": true, "state": "new", "store": {}}),
    ];
    for report in odd {
        assert_eq!(read(&report), Err(ReportError::Malformed));
    }
}
