//! The worker's queue table and arq's cron schedule against what the Python reference gave
//! (`scripts/rust_parity/worker_fixtures.py`).
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use heimdall_worker::cron::{CronSchedule, WEEKDAYS, next_cron};
use heimdall_worker::queues::{CronTask, QUEUES, spec};
use pretty_assertions::assert_eq;
use serde_json::Value;
use time::PrimitiveDateTime;
use time::format_description::well_known::Iso8601;

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn opt(v: &Value) -> Option<u8> {
    match v {
        Value::Null => None,
        Value::String(day) => Some(u8::try_from(WEEKDAYS.iter().position(|d| d == day).unwrap()).unwrap()),
        v => Some(u8::try_from(v.as_u64().unwrap()).unwrap()),
    }
}

fn schedule(o: &Value) -> CronSchedule {
    CronSchedule {
        month: opt(&o["month"]),
        day: opt(&o["day"]),
        weekday: opt(&o["weekday"]),
        hour: opt(&o["hour"]),
        minute: opt(&o["minute"]),
        second: opt(&o["second"]),
        microsecond: u32::try_from(o["microsecond"].as_u64().unwrap()).unwrap(),
    }
}

fn parse(s: &str) -> PrimitiveDateTime {
    PrimitiveDateTime::parse(s, &Iso8601::DEFAULT).unwrap()
}

#[test]
fn queues_run_what_the_reference_ran() {
    let f = fixture("queues.json");
    let names: Vec<&str> = f["queues"].as_object().unwrap().keys().map(String::as_str).collect();
    let mut want: Vec<&str> = QUEUES.to_vec();
    let mut got = names.clone();
    want.sort_unstable();
    got.sort_unstable();
    assert_eq!(got, want);
    for queue in QUEUES {
        let py = &f["queues"][queue];
        let s = spec(queue).unwrap();
        assert_eq!(s.queue, queue);
        assert_eq!(s.max_jobs as u64, py["max_jobs"].as_u64().unwrap(), "{queue}");
        assert_eq!(s.job_timeout.as_secs(), py["job_timeout"].as_u64().unwrap(), "{queue}");
        // The functions: every queue runs adapter runs; the default queue also fetches tiles,
        // once each (`max_tries=1`), its answer kept 10 s.
        let functions: Vec<&str> =
            py["functions"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(functions[0], "execute_run");
        assert_eq!(s.tiles, functions.contains(&"fetch_tile"), "{queue}");
        if let Some(tile) = py["functions"].as_array().unwrap().iter().find(|f| f["name"] == "fetch_tile") {
            assert_eq!(tile["max_tries"], 1);
            assert_eq!(tile["keep_result_s"].as_u64(), Some(heimdall_jobs::tile_queue::RESULT_KEEP_S));
        }
        let crons = py["cron_jobs"].as_array().unwrap();
        // Trusted timestamps (EVD-006), the sanctions lists (INV-006), monitors, the webhook (CORE-008/009),
        // area alerts (GEO-007) and rules (CORE-016) came after the reference.
        let later = [
            CronTask::StampEvidence,
            CronTask::RefreshSanctions,
            CronTask::RunMonitors,
            CronTask::WatchAreas,
            CronTask::RunRules,
            CronTask::PushAlerts,
        ];
        let ported: Vec<_> = s.crons.iter().filter(|c| !later.contains(&c.task)).collect();
        assert_eq!(s.crons.len() - ported.len(), if queue == "default" { later.len() } else { 0 });
        assert_eq!(ported.len(), crons.len(), "{queue}");
        for (rust, py) in ported.into_iter().zip(crons) {
            assert_eq!(rust.name, py["name"].as_str().unwrap());
            assert_eq!(rust.schedule, schedule(py), "{queue}");
            assert_eq!(rust.run_at_startup, py["run_at_startup"].as_bool().unwrap());
            assert_eq!(rust.unique, py["unique"].as_bool().unwrap());
            // One try, no result kept: a failed check waits for its next tick.
            assert_eq!(py["max_tries"], 1);
            let task = match rust.name {
                "cron:verify_integrity_task" => CronTask::VerifyIntegrity,
                _ => CronTask::AdvanceInvestigations,
            };
            assert_eq!(rust.task, task);
        }
        // arq's own key, under Heimdall's prefix now that arq is gone (ADR-0044).
        assert_eq!(py["health_check_key"].as_str().unwrap(), format!("arq:health-check:{queue}"));
        assert_eq!(s.health_check_key, format!("heimdall:health-check:{queue}"));
    }
    assert_eq!(spec("nope").unwrap_err().to_string(), f["unknown_queue"].as_str().unwrap());
    assert_eq!(spec("").unwrap_err().to_string(), f["unknown_queue"].as_str().unwrap());
}

#[test]
fn cron_ticks_fall_where_arq_put_them() {
    let f = fixture("cron.json");
    let cases = f["cases"].as_array().unwrap();
    assert!(cases.len() > 1000);
    for case in cases {
        let s = schedule(&case["options"]);
        let got = next_cron(parse(case["previous"].as_str().unwrap()), &s);
        assert_eq!(got, parse(case["next"].as_str().unwrap()), "{case}");
    }
}
