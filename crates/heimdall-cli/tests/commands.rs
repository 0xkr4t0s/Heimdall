//! The commands beyond the Python fixtures: the OpenAPI document as `npm run gen:api` reads it, the
//! adapter list, the `db` group, prompts, and the command lines `deploy/` runs.
#![allow(clippy::unwrap_used)]

use std::io::Cursor;
use std::process::Command as Process;

use base64::Engine as _;
use clap::Parser as _;
use heimdall_adapter_sdk::testing::{Reply, ScriptedServer};
use heimdall_cli::{Cli, Command, Console};
use heimdall_store::testing::TestDatabase;
use pretty_assertions::assert_eq;
use serde_json::Value;

/// Runs `argv` (without the program name) in-process: exit code, stdout, stderr.
async fn run(argv: &[&str], environ: &[(String, String)], stdin: &str) -> (u8, String, String) {
    let mut args = vec!["heimdall"];
    args.extend_from_slice(argv);
    let command = Cli::try_parse_from(&args).unwrap().command;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut input = Cursor::new(stdin.as_bytes().to_vec());
    let code = {
        let mut console = Console { out: &mut out, err: &mut err, input: &mut input, interactive: false };
        heimdall_cli::run(command, &mut console, environ).await
    };
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn db_environ(tdb: &TestDatabase) -> Vec<(String, String)> {
    let at = |variable: &str, default: &str| {
        let base = std::env::var(variable).unwrap_or_else(|_| default.to_owned());
        let base = base.replacen("postgresql+asyncpg://", "postgresql://", 1);
        format!("{}/{}", base.rsplit_once('/').unwrap().0, tdb.name())
    };
    vec![
        (
            "HEIMDALL_DB__URL".to_owned(),
            at("HEIMDALL_TEST_APP_URL", "postgresql://heimdall_app:test-app@127.0.0.1:55432/heimdall"),
        ),
        (
            "HEIMDALL_DB__MIGRATION_URL".to_owned(),
            at("HEIMDALL_TEST_OWNER_URL", "postgresql://heimdall:test-owner@127.0.0.1:55432/heimdall"),
        ),
    ]
}

/// `npm run gen:api` writes this output to `frontend/src/api/openapi.json`; the committed file must
/// be what it writes, byte for byte.
#[tokio::test]
async fn openapi_prints_the_committed_document() {
    let (code, stdout, _) = run(&["openapi"], &[], "").await;
    assert_eq!(code, 0);
    assert_eq!(stdout, include_str!("../../../frontend/src/api/openapi.json"));
}

#[tokio::test]
async fn each_adapter_is_listed_as_python_listed_it() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/cli.json")).unwrap();
    let python: Vec<&str> =
        fixture["adapters"].as_array().unwrap().iter().map(|l| l.as_str().unwrap()).collect();
    let (code, stdout, _) = run(&["adapters"], &[], "").await;
    assert_eq!(code, 0);
    assert!(!stdout.is_empty());
    for line in stdout.lines() {
        let name = line.split_whitespace().next().unwrap_or("");
        if heimdall_adapters::WITHOUT_REFERENCE.contains(&name) {
            continue; // built in Rust; Python never had it
        }
        assert!(python.contains(&line), "{line:?} is not a line Python printed");
    }
}

#[tokio::test]
async fn secrets_key_is_32_random_bytes_in_url_safe_base64() {
    let (code, a, _) = run(&["secrets-key"], &[], "").await;
    let (_, b, _) = run(&["secrets-key"], &[], "").await;
    assert_eq!(code, 0);
    let key = a.trim_end();
    assert_eq!(base64::engine::general_purpose::URL_SAFE.decode(key).unwrap().len(), 32);
    assert_ne!(a, b);
}

/// Redis for the profile commands, or `None` (the test passes without running) unless
/// `HEIMDALL_TEST_REQUIRE_SERVICES=1`.
async fn test_redis() -> Option<(String, redis::aio::MultiplexedConnection)> {
    let url =
        std::env::var("HEIMDALL_TEST_REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:56379/15".to_owned());
    let connected = async { redis::Client::open(url.as_str())?.get_multiplexed_async_connection().await };
    match connected.await {
        Ok(conn) => Some((url, conn)),
        Err(e) => {
            assert!(std::env::var("HEIMDALL_TEST_REQUIRE_SERVICES").as_deref() != Ok("1"), "redis: {e}");
            None
        }
    }
}

#[tokio::test]
async fn profiles_add_list_and_recycle() {
    let Some((url, mut conn)) = test_redis().await else { return };
    let root = tempfile::tempdir().unwrap();
    let environ = vec![
        ("HEIMDALL_REDIS_URL".to_owned(), url),
        ("HEIMDALL_BROWSER__PROFILES_DIR".to_owned(), root.path().display().to_string()),
    ];
    let key = format!("cli_{}", std::process::id());
    let lease = format!("browser:lease:{key}:1");
    let _: () = redis::cmd("DEL")
        .arg(&lease)
        .arg(format!("browser:stats:{key}:0"))
        .query_async(&mut conn)
        .await
        .unwrap();

    assert_eq!(
        run(&["profiles", "add", &key], &environ, "").await,
        (0, format!("created {key}/0\n"), String::new())
    );
    assert_eq!(run(&["profiles", "add", &key], &environ, "").await.1, format!("created {key}/1\n"));
    let (code, _, err) = run(&["profiles", "add", "Not A Key"], &environ, "").await;
    assert_eq!(code, 1, "{err}");

    let _: () =
        redis::cmd("SET").arg(&lease).arg("run-7").arg("EX").arg(60).query_async(&mut conn).await.unwrap();
    let (code, out, _) = run(&["profiles", "list"], &environ, "").await;
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    let first = format!("{:24} created ", format!("{key}/0"));
    assert!(lines[0].starts_with(&first), "{out}");
    assert!(lines[0].ends_with("runs 0     failures 0   "), "{out}");
    assert!(lines[1].ends_with("failures 0   in use by run run-7"), "{out}");
    // `created` is the meta file's time, to the second, with its offset.
    let created = &lines[0][first.len()..first.len() + 25];
    assert!(created.ends_with("+00:00") && created.len() == 25, "{created:?}");

    let (code, out, _) = run(&["profiles", "recycle", &key], &environ, "").await;
    assert_eq!(code, 1);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with(&format!("recycled {key}/0 (old profile in ")), "{out}");
    assert_eq!(lines[1], format!("{key}/1 is in use by run run-7; skipped (use --force)"));
    let (code, out, _) = run(&["profiles", "recycle", &key, "--index", "1", "--force"], &environ, "").await;
    assert_eq!(code, 0);
    assert!(out.starts_with(&format!("recycled {key}/1")), "{out}");
    let _: () = redis::cmd("DEL").arg(&lease).query_async(&mut conn).await.unwrap();
}

#[tokio::test]
async fn migrate_takes_only_head() {
    let (code, _, err) = run(&["migrate", "0005"], &[], "").await;
    assert_eq!(code, 2);
    assert!(err.starts_with("Error: Invalid value: 0005:"), "{err}");
}

#[tokio::test]
async fn canary_input_that_does_not_validate_fails() {
    let (code, stdout, err) = run(&["canaries", "record"], &[], "not json").await;
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(err.starts_with("error: canary outcomes do not validate: invalid JSON"), "{err}");
    let (code, _, err) = run(&["canaries", "record"], &[], r#"[{"adapter":"demo_echo"}]"#).await;
    assert_eq!(code, 1);
    assert!(err.contains("0.status: field required"), "{err}");
}

#[tokio::test]
async fn a_bad_setting_is_named_without_its_value() {
    let environ = vec![("HEIMDALL_DB__POOL_SIZE".to_owned(), "lots-secret-value".to_owned())];
    let (code, _, err) = run(&["map", "info"], &environ, "").await;
    assert_eq!(code, 1);
    assert!(err.contains("HEIMDALL_DB__POOL_SIZE") || err.to_lowercase().contains("pool_size"), "{err}");
    assert!(!err.contains("lots-secret-value"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn db_migrate_builds_a_new_database_and_status_says_so() {
    let Some(tdb) = TestDatabase::empty().await else { return };
    let environ = db_environ(&tdb);
    let (code, _, _) = run(&["db", "status"], &environ, "").await;
    assert_eq!(code, 1, "migrations are pending");
    let (code, stdout, err) = run(&["db", "migrate"], &environ, "").await;
    assert_eq!((code, stdout.as_str()), (0, "migrated to head\n"));
    assert!(err.starts_with("ran 0012"), "{err}");
    let (code, stdout, _) = run(&["db", "status"], &environ, "").await;
    assert_eq!(code, 0);
    assert!(stdout.starts_with("applied: 0012"), "{stdout}");
    assert!(stdout.contains("pending: none\n"), "{stdout}");
    let (code, stdout, err) = run(&["migrate"], &environ, "").await;
    assert_eq!((code, stdout.as_str(), err.as_str()), (0, "migrated to head\n", ""));
    // Built by sqlx, so there is nothing to adopt.
    let (code, stdout, _) = run(&["db", "adopt"], &environ, "").await;
    assert_eq!(code, 0);
    assert_eq!(stdout, "already adopted\nran none\n");
    tdb.drop().await;
}

/// INV-006: a refresh through a loopback stand-in for OpenSanctions (the proxy of the route), then
/// what `status` says about it.
#[tokio::test(flavor = "multi_thread")]
async fn datasets_are_refreshed_and_listed() {
    let Some(tdb) = TestDatabase::migrated().await else { return };
    let file = "{\"id\":\"Q1\",\"schema\":\"Person\",\"caption\":\"Ivan Petrovsky\",\
                \"properties\":{\"name\":[\"Ivan Petrovsky\"],\"topics\":[\"sanction\"]}}\n";
    let index = serde_json::json!({"title": "Consolidated Sanctions", "version": "20261222-test", "resources": [
        {"name": "entities.ftm.json", "url": "http://data.example.org/entities.ftm.json", "size": file.len(),
         "checksum": "7ad4ada039cb2109c6274a6dab4da168d30fa68b"},
    ]});
    let server = ScriptedServer::routes([
        (
            "http://data.example.org/datasets/latest/sanctions/index.json".to_owned(),
            Reply::status(200).body(index.to_string()),
        ),
        ("http://data.example.org/entities.ftm.json".to_owned(), Reply::status(200).body(file)),
        ("http://files.example.net/leaks/index.json".to_owned(), Reply::status(200).body(index.to_string())),
    ])
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut environ = db_environ(&tdb);
    environ.extend([
        ("HEIMDALL_SANCTIONS__URL".to_owned(), "http://data.example.org/".to_owned()),
        ("HEIMDALL_SANCTIONS__DATASETS".to_owned(), r#"["sanctions","peps"]"#.to_owned()),
        ("HEIMDALL_SANCTIONS__DIR".to_owned(), dir.path().display().to_string()),
        ("HEIMDALL_EGRESS__ROUTES".to_owned(), format!(r#"{{"direct":{{"proxy":"{}"}}}}"#, server.url())),
    ]);
    let (code, out, _) = run(&["datasets", "status"], &environ, "").await;
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "no dataset loaded: run `heimdall datasets refresh opensanctions` or `heimdall datasets refresh \
             reference`\n"
        )
    );

    // The second collection isn't there: the first is loaded all the same, and the exit code says it.
    let (code, out, err) = run(&["datasets", "refresh", "opensanctions"], &environ, "").await;
    assert_eq!((code, err.as_str()), (1, "peps: failed: OpenSanctions answered 404 Not Found\n"), "{out}");
    assert!(
        out.ends_with(
            "sanctions: version 20261222-test loaded: 1 people and organisations, 0 designations (1 written, 0 removed)\n"
        ),
        "{out}"
    );
    let (code, out, _) = run(&["datasets", "status"], &environ, "").await;
    assert_eq!(code, 0);
    assert!(out.starts_with("opensanctions sanctions: version 20261222-test, 1 people"), "{out}");
    environ.retain(|(k, _)| k != "HEIMDALL_SANCTIONS__DATASETS");
    environ.push(("HEIMDALL_SANCTIONS__DATASETS".to_owned(), r#"["sanctions"]"#.to_owned()));
    let (code, out, _) = run(&["datasets", "refresh", "opensanctions"], &environ, "").await;
    assert_eq!((code, out.as_str()), (0, "sanctions: version 20261222-test is the newest\n"));

    // INV-011: the reference shelf is loaded by its own word, from wherever its index is.
    environ.push((
        "HEIMDALL_REFERENCE__DATASETS".to_owned(),
        r#"[{"name": "leaks", "url": "http://files.example.net/leaks/index.json"}]"#.to_owned(),
    ));
    let (code, out, err) = run(&["datasets", "refresh", "reference"], &environ, "").await;
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    assert!(
        out.ends_with("leaks: version 20261222-test loaded: 1 records, 0 links (1 written, 0 removed)\n"),
        "{out}"
    );
    let (_, out, _) = run(&["datasets", "status"], &environ, "").await;
    let shelf = out.lines().find(|l| l.starts_with("reference leaks: version 20261222-test, 1 records"));
    assert!(shelf.is_some() && out.lines().count() == 2, "{out}");
    tdb.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn db_adopt_refuses_a_database_python_did_not_build() {
    let Some(tdb) = TestDatabase::empty().await else { return };
    let (code, stdout, err) = run(&["db", "adopt"], &db_environ(&tdb), "").await;
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(err.contains("use `heimdall db migrate`"), "{err}");
    tdb.drop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn create_operator_asks_for_the_username_as_click_does() {
    let Some(tdb) = TestDatabase::migrated().await else { return };
    let pw = "correct horse battery";
    let (code, stdout, err) =
        run(&["create-operator"], &db_environ(&tdb), &format!("\nop\n{pw}\n{pw}\n")).await;
    assert_eq!(code, 0, "{err}");
    assert!(stdout.starts_with("Username: Username: Add this account"), "{stdout}");
    assert!(stdout.contains("otpauth://totp/Heimdall:op?secret="), "{stdout}");
    assert_eq!(err, "Password (12+ characters): Repeat password: ");
    tdb.drop().await;
}

#[tokio::test]
async fn the_end_of_the_input_at_a_prompt_aborts() {
    let (code, stdout, err) = run(&["create-operator"], &[], "").await;
    assert_eq!((code, stdout.as_str()), (1, "Username: "));
    assert_eq!(err, "\nAborted!\n");
    let (code, _, err) = run(&["create-operator", "--username", "op"], &[], "only one\n").await;
    assert_eq!(code, 1);
    assert!(err.ends_with("Aborted!\n"), "{err}");
}

#[test]
fn the_command_lines_deploy_runs_parse() {
    let compose = include_str!("../../../deploy/docker-compose.yml");
    let mut seen = 0;
    for line in compose.lines() {
        let Some(list) = line.trim().strip_prefix("command: [\"heimdall\"") else { continue };
        let words: Vec<String> = serde_json::from_str(&format!("[\"heimdall\"{list}")).unwrap();
        let cli = Cli::try_parse_from(&words).unwrap_or_else(|e| panic!("{words:?}: {e}"));
        match cli.command {
            Command::Api(args) => assert_eq!((args.host.as_str(), args.port), ("0.0.0.0", 8080)),
            Command::Worker { queue } => {
                assert!(["default", "media", "ai", "browser"].contains(&queue.as_str()))
            }
            Command::Migrate { revision } => assert_eq!(revision, "head"),
            Command::Collector => {}
            other => panic!("unexpected {other:?}"),
        }
        seen += 1;
    }
    assert!(seen >= 7, "found {seen} heimdall commands in docker-compose.yml");
}

// The one process started here is the binary under test, not an outside tool.
#[allow(clippy::disallowed_methods)]
#[test]
fn the_binary_reports_usage_errors_with_exit_2() {
    let bin = env!("CARGO_BIN_EXE_heimdall");
    let out = Process::new(bin).arg("--no-such-option").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = Process::new(bin).arg("verify").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "Error: Invalid value: use --all or --sha256\n");
    let out = Process::new(bin).arg("--help").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("create-operator"));
}

/// `heimdall api` as the deployment runs it: the binary serves the API on the port it was given.
#[allow(clippy::disallowed_methods)] // the binary under test
#[tokio::test(flavor = "multi_thread")]
async fn the_api_command_serves_the_api() {
    use std::io::{Read as _, Write as _};

    let Some(tdb) = TestDatabase::migrated().await else { return };
    let evidence = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Process::new(env!("CARGO_BIN_EXE_heimdall"))
        .args(["api", "--host", "127.0.0.1", "--port", &port.to_string()])
        .env_clear()
        .envs(db_environ(&tdb))
        // The default, /evidence, isn't writable outside the image.
        .env("HEIMDALL_EVIDENCE_DIR", evidence.path())
        .env(
            "HEIMDALL_REDIS_URL",
            std::env::var("HEIMDALL_TEST_REDIS_URL")
                .unwrap_or_else(|_| "redis://127.0.0.1:56379/15".to_owned()),
        )
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut answer = String::new();
    for _ in 0..100 {
        if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            stream
                .write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .unwrap();
            answer.clear();
            stream.read_to_string(&mut answer).unwrap();
            // It serves before its first connection to the database is up, which takes a moment on a
            // busy machine; until then it says "degraded".
            if !answer.contains("degraded") {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    child.kill().unwrap();
    let _ = child.wait();
    tdb.drop().await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        answer.ends_with(r#"{"status":"ok","version":"0.1.0","database":true,"redis":true}"#),
        "{answer}"
    );
}
