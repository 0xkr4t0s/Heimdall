//! The commands against what the Python command line printed (`tests/fixtures/cli.json`, written by
//! `scripts/rust_parity/cli_fixtures.py`). The scenarios run in order on one scratch database, as
//! they ran in Python, each with its own map and skill directories; stdout must match byte for
//! byte (the TOTP secret masked), the exit code must match, and the error stream must carry the
//! error line Click wrote or the message of the exception Python let escape.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::path::Path;

use base64::Engine as _;
use clap::Parser as _;
use heimdall_cli::{Cli, Console};
use heimdall_maps::pyjson::PyJson;
use heimdall_store::sqlx::{self, AssertSqlSafe};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::{Map, Value};

const DOWN_URL: &str = "postgresql://heimdall_app:test-app@127.0.0.1:1/heimdall";

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/cli.json")).unwrap()
}

/// The URL of a role's test connection, pointed at `database`.
fn url(variable: &str, default: &str, database: &str) -> String {
    let base = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
    let base = base.replacen("postgresql+asyncpg://", "postgresql://", 1);
    format!("{}/{database}", base.rsplit_once('/').unwrap().0)
}

fn lay_out(root: &Path, files: &Map<String, Value>, binary: bool) {
    for (rel, content) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = content.as_str().unwrap();
        if binary {
            std::fs::write(&path, base64::engine::general_purpose::STANDARD.decode(text).unwrap()).unwrap();
        } else {
            std::fs::write(&path, text).unwrap();
        }
    }
}

fn fill(value: &str, places: &[(&str, String)]) -> String {
    places.iter().fold(value.to_owned(), |acc, (key, real)| acc.replace(&format!("{{{key}}}"), real))
}

/// The secret on the `  secret: ` line, wherever it appears, as `{secret}`.
fn mask(stdout: &str) -> String {
    let secret = stdout.lines().find_map(|l| l.strip_prefix("  secret: ")).map(str::to_owned);
    match secret {
        Some(s) if !s.is_empty() => stdout.replace(&s, "{secret}"),
        _ => stdout.to_owned(),
    }
}

async fn execute(db: &heimdall_store::Database, statements: &Value) {
    for statement in statements.as_array().unwrap() {
        sqlx::query(AssertSqlSafe(statement.as_str().unwrap().to_owned())).execute(db.pool()).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_print_what_python_printed() {
    let Some(tdb) = TestDatabase::migrated().await else { return };
    let app_url = url(
        "HEIMDALL_TEST_APP_URL",
        "postgresql://heimdall_app:test-app@127.0.0.1:55432/heimdall",
        tdb.name(),
    );
    let owner_url = url(
        "HEIMDALL_TEST_OWNER_URL",
        "postgresql://heimdall:test-owner@127.0.0.1:55432/heimdall",
        tdb.name(),
    );
    let evidence = tempfile::tempdir().unwrap();
    let fixture = fixture();
    let mut failures = Vec::new();
    for sc in fixture["scenarios"].as_array().unwrap() {
        let name = sc["name"].as_str().unwrap();
        let work = tempfile::tempdir().unwrap();
        let map_dir = work.path().join("map");
        let skills = work.path().join("skills");
        std::fs::create_dir_all(&map_dir).unwrap();
        if let Some(files) = sc.get("map").and_then(Value::as_object) {
            lay_out(&map_dir, files, true);
        }
        if let Some(files) = sc.get("skills").and_then(Value::as_object) {
            lay_out(&skills, files, false);
        }
        if let Some(seed) = sc.get("seed") {
            lay_out(evidence.path(), seed["files"].as_object().unwrap(), true);
            execute(&tdb.owner(), &seed["sql"]).await;
        }
        if let Some(tamper) = sc.get("tamper") {
            execute(&tdb.superuser(), tamper).await;
        }
        let places = [
            ("down_url", DOWN_URL.to_owned()),
            ("skills", skills.display().to_string()),
            ("map_dir", map_dir.display().to_string()),
        ];
        let mut environ = vec![
            ("HEIMDALL_DB__URL".to_owned(), app_url.clone()),
            ("HEIMDALL_DB__MIGRATION_URL".to_owned(), owner_url.clone()),
            ("HEIMDALL_EVIDENCE_DIR".to_owned(), evidence.path().display().to_string()),
            ("HEIMDALL_MAP__DIR".to_owned(), map_dir.display().to_string()),
        ];
        if sc.get("skills").is_some() && sc.get("no_skills_env").is_none() {
            environ.push(("HEIMDALL_GEOINT__EXTRA_SKILLS_DIR".to_owned(), skills.display().to_string()));
        }
        for (key, value) in sc["env"].as_object().unwrap() {
            environ.retain(|(k, _)| k != key);
            environ.push((key.clone(), fill(value.as_str().unwrap(), &places)));
        }
        let mut argv = vec!["heimdall".to_owned()];
        argv.extend(sc["argv"].as_array().unwrap().iter().map(|a| fill(a.as_str().unwrap(), &places)));
        let command = Cli::try_parse_from(&argv).unwrap_or_else(|e| panic!("{name}: {e}")).command;
        let stdin = sc["stdin"].as_str().unwrap_or("").to_owned();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = Cursor::new(stdin.into_bytes());
        let code = {
            let mut console = Console { out: &mut out, err: &mut err, input: &mut input, interactive: false };
            heimdall_cli::run(command, &mut console, &environ).await
        };
        let stdout = mask(&String::from_utf8(out).unwrap())
            .replace(&work.path().display().to_string(), "{work}")
            .replace(&evidence.path().display().to_string(), "{evidence}");
        let stderr = String::from_utf8(err).unwrap();
        let expected_code = sc["exit_code"].as_u64().unwrap();
        if u64::from(code) != expected_code || stdout != sc["stdout"].as_str().unwrap() {
            failures.push(format!(
                "{name}: exit {code} (Python {expected_code})\n--- Rust stdout\n{stdout}--- Python stdout\n{}--- Rust stderr\n{stderr}",
                sc["stdout"].as_str().unwrap()
            ));
            continue;
        }
        if let Some(error) = sc.get("error").and_then(Value::as_str) {
            let wanted =
                if error.starts_with("Error: ") { error.to_owned() } else { format!("error: {error}") };
            // A password prompt has no line ending of its own (the operator's Enter gives it one).
            if !stderr.lines().any(|l| l.ends_with(&wanted)) {
                failures.push(format!("{name}: stderr lacks {wanted:?}:\n{stderr}"));
            }
        }
        if let Some(lock) = sc.get("lock") {
            let written: Value =
                serde_json::from_str(&std::fs::read_to_string(skills.join("skills.lock.json")).unwrap())
                    .unwrap();
            if &written != lock {
                failures.push(format!("{name}: lock {written} differs from Python's {lock}"));
            }
        }
    }
    tdb.drop().await;
    assert!(failures.is_empty(), "{} of the scenarios differ:\n\n{}", failures.len(), failures.join("\n\n"));
}

#[test]
fn fetch_basemap_summary_is_pythons_line() {
    for case in fixture()["summaries"].as_array().unwrap() {
        let manifest: PyJson = heimdall_cli::pyout::sorted(&case["manifest"]);
        assert_eq!(heimdall_cli::commands::map::summary(&manifest), case["line"].as_str().unwrap());
    }
}
