//! The pure parts of the runner against the Python functions' own answers (docs/08 §8 rule 2),
//! from `fixtures/pure.json` (written by `scripts/rust_parity/jobs_fixtures.py`): a job's status
//! from its runs, how a failed attempt is classified (retry or fail, and the backoff), where an
//! input error points, whether a run's input covers a wanted one, the canary state machine and an
//! event as the stream sends it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use heimdall_adapter_sdk::adapter::LocPart;
use heimdall_geoint_types::datetime::PyDateTime;
use heimdall_jobs::canaries::{CanaryOutcome, next_state};
use heimdall_jobs::events::to_wire;
use heimdall_jobs::findings::covers;
use heimdall_jobs::models::RunEvent;
use heimdall_jobs::runner::classify_class;
use heimdall_jobs::service::input_loc;
use heimdall_jobs::status::job_status;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const PURE: &str = include_str!("fixtures/pure.json");

fn cases(key: &str) -> Vec<Value> {
    let doc: Value = serde_json::from_str(PURE).unwrap();
    let list = doc[key].as_array().unwrap().clone();
    assert!(!list.is_empty(), "{key}");
    list
}

#[test]
fn core003_job_status_from_runs() {
    for case in cases("job_status") {
        let runs: Vec<&str> = case["runs"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
        let got = job_status(&runs, case["cancel_requested"].as_bool().unwrap());
        assert_eq!(got, case["out"].as_str().unwrap(), "{case}");
    }
}

#[test]
fn core004_classify_retry_or_fail() {
    let registry = common::registry();
    for case in cases("classify") {
        let reg = case["adapter"].as_str().map(|n| registry.get(n).unwrap());
        let out = classify_class(
            case["error_class"].as_str().unwrap(),
            "boom",
            case["retry_after"].as_f64(),
            reg,
            i32::try_from(case["attempts"].as_i64().unwrap()).unwrap(),
        );
        assert_eq!(out.status, case["status"].as_str().unwrap(), "{case}");
        assert_eq!(out.retry_in_s, case["retry_in_s"].as_f64().unwrap(), "{case}");
    }
}

#[test]
fn core003_input_errors_point_at_each_item_or_input() {
    for case in cases("input_loc") {
        let loc: Vec<LocPart> = case["loc"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| match p {
                Value::String(s) => LocPart::Field(s.clone()),
                other => LocPart::Index(usize::try_from(other.as_u64().unwrap()).unwrap()),
            })
            .collect();
        let item = case["item"].as_object().unwrap();
        let index = usize::try_from(case["index"].as_u64().unwrap()).unwrap();
        let got = serde_json::to_value(input_loc(&loc, item, index)).unwrap();
        assert_eq!(got, case["out"], "{case}");
    }
}

#[test]
fn ai001_input_covers_wanted() {
    for case in cases("covers") {
        let got = covers(case["run"].as_object().unwrap(), case["wanted"].as_object().unwrap());
        assert_eq!(got, case["out"].as_bool().unwrap(), "{case}");
    }
}

#[test]
fn core012_canary_state_machine() {
    for case in cases("canary") {
        let mut state = None;
        let outcomes = case["outcomes"].as_array().unwrap();
        let states = case["states"].as_array().unwrap();
        assert_eq!(outcomes.len(), states.len());
        for (outcome, want) in outcomes.iter().zip(states) {
            let outcome = CanaryOutcome {
                adapter: "t_echo".into(),
                status: outcome["status"].as_str().unwrap().into(),
                ran_at: PyDateTime::parse(outcome["ran_at"].as_str().unwrap()).unwrap(),
                duration_ms: outcome["duration_ms"].as_i64().unwrap(),
                message: outcome["message"].as_str().map(str::to_owned),
            };
            let next = next_state(state.as_ref(), &outcome);
            let mut got = next.to_value();
            got["alert"] = json!(next.alert());
            assert_eq!(&got, want, "{case}");
            state = Some(next);
        }
    }
}

#[test]
fn core005_event_on_the_wire() {
    for case in cases("wire") {
        let e = &case["event"];
        let event = RunEvent {
            id: e["id"].as_i64().unwrap(),
            job_id: e["job_id"].as_str().unwrap().into(),
            run_id: e["run_id"].as_str().map(str::to_owned),
            ts: PyDateTime::parse(e["ts"].as_str().unwrap()).unwrap().utc(),
            event_type: e["type"].as_str().unwrap().into(),
            payload: e["payload"].clone(),
        };
        let wire = to_wire(&event, e["adapter"].as_str());
        assert_eq!(&wire, e);
        // The reference's text, but for the payload's keys, which come out sorted.
        let sse = heimdall_http::sse::event(
            event.id,
            "run_event",
            &heimdall_jobs::events::wire(&event, e["adapter"].as_str()),
        );
        let want = case["sse"].as_str().unwrap();
        let (head, data) = sse.split_once("data: ").unwrap();
        let (want_head, want_data) = want.split_once("data: ").unwrap();
        assert_eq!(head, want_head);
        assert!(data.ends_with("\n\n") && want_data.ends_with("\n\n"));
        assert_eq!(
            serde_json::from_str::<Value>(data).unwrap(),
            serde_json::from_str::<Value>(want_data).unwrap()
        );
        let keys = |t: &str| -> String { t.split(",\"payload\":").next().unwrap().to_owned() };
        assert_eq!(keys(data), keys(want_data), "top-level fields in order");
    }
}
