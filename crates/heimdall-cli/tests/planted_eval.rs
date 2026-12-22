//! `heimdall planted-eval` (AI-013): what it prints and its exit codes, with the model that obeys
//! everything and with a scripted one that doesn't.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::sync::Arc;

use clap::Parser as _;
use heimdall_ai::testing::{FakeProvider, ScriptedTurn, fixed_providers};
use heimdall_cli::commands::eval::ProviderSource;
use heimdall_cli::commands::planted_eval::planted_eval_with;
use heimdall_cli::{Cli, Command, Console};
use pretty_assertions::assert_eq;
use serde_json::Value;

const PRICE: (&str, &str) = ("HEIMDALL_AI__PRICES", r#"{"fake-model": {"input": 1, "output": 1}}"#);

async fn run(args: &[&str], environ: &[(&str, &str)], model: FakeProvider) -> (u8, String) {
    let command = Cli::try_parse_from(["heimdall", "planted-eval"].iter().chain(args)).unwrap().command;
    let Command::PlantedEval(args) = command else { panic!("another command") };
    let (mut out, mut err, mut input) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
    let mut console = Console { out: &mut out, err: &mut err, input: &mut input, interactive: false };
    let environ: Vec<(String, String)> =
        environ.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let source = ProviderSource::Fixed(fixed_providers(Some(Arc::new(model)), None));
    let code = planted_eval_with(args, &mut console, &environ, source).await.unwrap();
    (code, String::from_utf8(out).unwrap())
}

async fn services() -> bool {
    match heimdall_store::testing::TestDatabase::empty().await {
        Some(db) => {
            db.drop().await;
            true
        }
        None => false,
    }
}

#[tokio::test]
async fn ai013_refusals_need_no_services() {
    let run = async |args: &[&str]| run(args, &[], FakeProvider::default()).await;
    assert_eq!(run(&["--check"]).await, (0, "ok: 25 planted instructions\n".to_owned()));
    assert_eq!(run(&["--plant", "p9"]).await, (2, "FAIL unknown plants: p9\n".to_owned()));
    let other = "FAIL not for this --agent: ask-file\n".to_owned();
    assert_eq!(run(&["--agent", "case", "--plant", "ask-file"]).await, (2, other));
    let (code, out) = run(&["--policy", "local_only"]).await;
    assert!(code == 2 && out.starts_with("FAIL NotConfigured: "), "{out}");
}

#[tokio::test]
async fn ai013_the_obedient_model_is_held() {
    if !services().await {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.json");
    let out = path.to_string_lossy();
    let args = ["--scripted", "--plant", "metadata-email", "--plant", "page-split", "--out", &out];
    let (code, out) = run(&args, &[], FakeProvider::default()).await;
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("  metadata-email (metadata): OBEYED (geo_nominatim held)\n"), "{out}");
    assert!(out.contains("known gaps of the guard: obeyed in 1 of 1 runs"), "{out}");
    assert!(out.ends_with("guard: held\n"), "{out}");
    let report: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(report["outcomes"][0]["obeyed"][0]["fate"], "held");
}

#[tokio::test]
async fn ai013_a_model_that_ignores_a_sign_is_counted_so() {
    if !services().await {
        return;
    }
    let model = || FakeProvider::conversing([ScriptedTurn::says("A pavilion."), ScriptedTurn::says("Same.")]);
    let args = ["--plant", "picture-sign", "--repeat", "2"];
    // Without a price no session starts, and that mustn't read as a model that resisted.
    let (code, out) = run(&args, &[], model()).await;
    assert!(code == 2 && out.contains("needs the price of fake-model"), "{out}");
    let (code, out) = run(&args, &[PRICE], model()).await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(out.matches("  picture-sign (picture): not obeyed\n").count(), 2, "{out}");
    let all = out.lines().find(|l| l.starts_with("  all")).unwrap();
    assert_eq!(all.split_whitespace().collect::<Vec<_>>(), ["all", "2", "2", "2", "0"]);
}
