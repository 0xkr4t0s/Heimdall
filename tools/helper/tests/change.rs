//! AI-016: a session's change on its way out (card K3). The container is a stand-in; `change.sh` and
//! `check.py` of its image run here, and so does the real Git, with a folder for the repository.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use common::FakeDocker;
use heimdall_helper::actions::Actions;
use heimdall_helper_protocol::change::{Area, BranchState, ChangeKind, ChangeReport, SentChange, Unshown};
use heimdall_helper_protocol::{Failure, FailureCode};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ID: &str = "0a1b2c3d";
const REPOSITORY: &str = "https://github.com/me/heimdall";

/// Runs Git as the test: without anyone's settings, and with an identity of its own.
fn git(folder: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for who in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{who}_NAME"), "Test").env(format!("GIT_{who}_EMAIL"), "test@localhost");
    }
    let output = command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(folder)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(name)
}

/// A repository, a session's copy of it, and a helper.
struct Bench {
    docker: FakeDocker,
    actions: Arc<Actions>,
}

impl Bench {
    fn new() -> Self {
        let sessions = json!([{
            "CreatedAt": "2026-12-22T10:00:00Z",
            "Labels": {"io.heimdall.helper.session": ID},
            "Name": "x",
        }]);
        let docker = FakeDocker::new().with("volumes", "x\n").with("inspect", &sessions.to_string());
        let folder = docker.folder().to_owned();
        for name in ["git", "gh"] {
            symlink(script(&format!("tests/fake-{name}.sh")), folder.join(name)).unwrap();
        }
        // A hook of the operator's own that must never run.
        fs::create_dir(folder.join("hooks")).unwrap();
        let hook = folder.join("hooks/pre-push");
        fs::write(&hook, format!("#!/bin/sh\ntouch {}\n", folder.join("hooked").display())).unwrap();
        fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
        let config = format!(
            "[user]\nname = Ana Operator\nemail = ana@example.org\n[core]\nhooksPath = {}\n\
             [url \"{}\"]\ninsteadOf = {REPOSITORY}\n",
            folder.join("hooks").display(),
            folder.join("remote.git").display(),
        );
        fs::write(folder.join("gitconfig"), config).unwrap();

        git(&folder, &["init", "--quiet", "--initial-branch=main", "first"]);
        let first = folder.join("first");
        for (path, content) in [
            ("src/lib.rs", "fn one() {}\n"),
            ("migrations/0001.sql", "SELECT 1;\n"),
            ("run.sh", "echo\n"),
            ("old.txt", "old\n"),
            ("picture", "a\0b"),
        ] {
            write(&first, path, content);
        }
        git(&first, &["add", "."]);
        git(&first, &["commit", "--quiet", "--message", "First"]);
        git(&folder, &["clone", "--quiet", "--bare", "first", "remote.git"]);
        git(&folder, &["clone", "--quiet", "remote.git", "session"]);
        git(&folder.join("session"), &["switch", "--quiet", "--create", &format!("code/{ID}")]);

        let mut settings = docker.settings();
        settings.code.repository = REPOSITORY.into();
        settings.code.git = Some(folder.join("git"));
        settings.code.gh = Some(folder.join("gh"));
        let actions = docker.actions(&settings);
        Self { docker, actions }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.docker.folder().join(name)
    }

    fn session(&self) -> PathBuf {
        self.path("session")
    }

    fn remote(&self, args: &[&str]) -> String {
        git(&self.path("remote.git"), args)
    }

    fn commit(&self, message: &str) {
        git(&self.session(), &["add", "--all"]);
        git(&self.session(), &["commit", "--quiet", "--message", message]);
    }

    /// What the container would print.
    fn take_out(&self) {
        let output = Command::new("sh")
            .arg(script("images/code/change.sh"))
            .args([self.session().to_str().unwrap(), "main"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        fs::write(self.path("change"), output.stdout).unwrap();
    }

    async fn ask(&self, action: &str, given: Value) -> Result<Value, Failure> {
        let ((events, mut heard), (_say, messages)) = (mpsc::channel(1), mpsc::channel(1));
        tokio::spawn(async move { while heard.recv().await.is_some() {} });
        self.actions.run(action, given, messages, &CancellationToken::new(), &events).await
    }

    async fn review(&self) -> Result<ChangeReport, Failure> {
        self.ask("code_review", json!({"session": ID})).await.map(|r| serde_json::from_value(r).unwrap())
    }

    async fn taken(&self) -> ChangeReport {
        self.take_out();
        self.review().await.unwrap()
    }

    async fn send(&self, version: &str) -> Result<SentChange, Failure> {
        let given =
            json!({"session": ID, "version": version, "title": "Add two", "text": "Why:\r\nit was missing"});
        self.ask("code_pull_request", given).await.map(|r| serde_json::from_value(r).unwrap())
    }

    fn branches(&self) -> String {
        self.remote(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
    }
}

fn write(folder: &Path, path: &str, content: &str) {
    let path = folder.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[tokio::test]
async fn a_change_is_reviewed_and_that_very_change_becomes_a_pull_request() {
    let bench = Bench::new();
    let session = bench.session();
    write(&session, "src/lib.rs", "fn one() {}\nfn two() {}\n");
    write(&session, "migrations/0002.sql", "SELECT 2;\n");
    write(&session, "picture", "a\0c");
    fs::remove_file(session.join("old.txt")).unwrap();
    fs::set_permissions(session.join("run.sh"), PermissionsExt::from_mode(0o755)).unwrap();
    bench.commit("Add two\n\nIt was missing.");
    write(&session, "forgotten.txt", "x");
    let main = bench.remote(&["rev-parse", "main"]);

    let report = bench.taken().await;
    assert_eq!((report.base.as_str(), &report.problems), (main.as_str(), &vec![]));
    assert_eq!(report.head, git(&session, &["rev-parse", "HEAD"]));
    assert_eq!(report.messages, ["Add two\n\nIt was missing."]);
    assert_eq!(report.uncommitted, ["forgotten.txt"]);
    assert_eq!((report.branch.as_str(), report.branch_state), ("code/0a1b2c3d", BranchState::New));
    assert_eq!(report.author, "Ana Operator <ana@example.org>");
    let files: Vec<_> = report.files.iter().map(|f| (f.path.as_str(), f.kind, f.added, f.removed)).collect();
    assert_eq!(
        files,
        [
            ("migrations/0002.sql", ChangeKind::Added, 1, 0),
            ("old.txt", ChangeKind::Deleted, 0, 1),
            ("picture", ChangeKind::Modified, 0, 0),
            ("run.sh", ChangeKind::Modified, 0, 0),
            ("src/lib.rs", ChangeKind::Modified, 1, 0),
        ]
    );
    assert_eq!(report.files[0].areas, [Area::Migrations]);
    assert_eq!(report.files[2].unshown, Some(Unshown::Binary));
    assert!(report.files[3].executable && !report.files[4].executable);
    assert_eq!(report.files[4].diff.as_deref(), Some("@@ -1 +1,2 @@\n fn one() {}\n+fn two() {}\n"));
    assert_eq!(bench.branches(), "main", "looking sends nothing");
    // The same change has the same name.
    assert_eq!(bench.taken().await.version, report.version);

    let sent = bench.send(&report.version).await.unwrap();
    assert_eq!(sent.url.as_deref(), Some("https://github.com/me/heimdall/pull/7"));
    assert!(!sent.updated && sent.problem.is_none());
    assert_eq!(bench.branches(), "code/0a1b2c3d\nmain");
    assert_eq!(bench.remote(&["rev-parse", "main"]), main);
    assert_eq!(
        bench.remote(&["rev-parse", "code/0a1b2c3d", "code/0a1b2c3d^"]),
        format!("{}\n{main}", sent.commit)
    );
    let tree = |of: &str| format!("{of}^{{tree}}");
    assert_eq!(
        bench.remote(&["rev-parse", &tree(&sent.commit)]),
        git(&session, &["rev-parse", &tree("HEAD")])
    );
    assert_eq!(
        bench.remote(&["log", "-1", "--format=%an <%ae>%n%B", &sent.commit]),
        "Ana Operator <ana@example.org>\nAdd two\n\nWhy:\nit was missing\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n"
            .trim_end()
    );
    let body: Value = serde_json::from_str(&fs::read_to_string(bench.path("gh-body")).unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"title": "Add two", "body": "Why:\r\nit was missing", "head": "code/0a1b2c3d", "base": "main"})
    );
    let asked = fs::read_to_string(bench.path("gh-log")).unwrap();
    assert!(
        asked.starts_with("api --hostname github.com --method GET repos/me/heimdall/pulls -f head=me:code/")
    );
    assert!(!bench.path("hooked").exists(), "no hook runs");

    // More work in the session adds to the same branch and the same pull request.
    fs::write(bench.path("pulls"), r#"[{"html_url": "https://github.com/me/heimdall/pull/7"}]"#).unwrap();
    bench.commit("The rest");
    let more = bench.taken().await;
    assert_eq!((more.branch_state, more.files.len()), (BranchState::Sent, 6));
    assert_eq!(
        bench.send(&report.version).await.unwrap_err().code,
        FailureCode::NotAllowed,
        "looked at before"
    );
    let again = bench.send(&more.version).await.unwrap();
    assert!(again.updated);
    assert_eq!(bench.remote(&["rev-parse", "code/0a1b2c3d^"]), sent.commit);
    // Asked twice, it is sent once.
    assert_eq!(bench.send(&more.version).await.unwrap().commit, again.commit);

    // Whoever takes the change out has neither a network nor Claude's sign-in.
    let log = bench.docker.log();
    let created: Vec<&String> = log.iter().filter(|l| l.starts_with("create ")).take(2).collect();
    assert!(created[0].split(' ').next_back().unwrap().starts_with("heimdall-helper/proxy:"), "{created:#?}");
    assert!(created[1].ends_with(" /opt/heimdall/change.sh /work/0a1b2c3d main"), "{created:#?}");
    assert!(created[1].contains("-code-0a1b2c3d,dst=/work") && !created[1].contains("/claude"));
    assert!(bench.docker.made().iter().all(|(_, removed)| *removed));
}

#[tokio::test]
async fn a_change_that_reaches_outside_the_source_is_refused() {
    for (name, wanted) in [
        ("link", "link is a symbolic link."),
        ("module", "module is a submodule."),
        ("gitmodules", ".gitmodules sets up submodules."),
        ("name", "a\\u{202e}b has a name with unusual characters."),
    ] {
        let bench = Bench::new();
        let session = bench.session();
        match name {
            "link" => symlink("/etc/passwd", session.join("link")).unwrap(),
            "module" => {
                let entry = format!("160000,{},module", git(&session, &["rev-parse", "HEAD"]));
                git(&session, &["update-index", "--add", "--cacheinfo", &entry]);
                git(&session, &["commit", "--quiet", "--message", "x"]);
            }
            "gitmodules" => write(&session, ".gitmodules", "[submodule \"x\"]\n"),
            _ => write(&session, "a\u{202e}b", "x"),
        }
        if name != "module" {
            bench.commit("x");
        }
        let report = bench.taken().await;
        // It can be read, and not be sent.
        assert_eq!((report.files.len(), &report.problems[..]), (1, &[wanted.to_owned()][..]), "{name}");
        assert_eq!(bench.send(&report.version).await.unwrap_err().code, FailureCode::NotAllowed);
        assert_eq!(bench.branches(), "main");
    }

    let bench = Bench::new();
    bench.take_out();
    let honest = fs::read_to_string(bench.path("change")).unwrap();
    for path in ["../evil", "/etc/evil", ".git/config", ".GIT/hooks/pre-push", "src/../../evil"] {
        let patch = format!(
            "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+x\n"
        );
        fs::write(bench.path("change"), format!("{honest}{patch}")).unwrap();
        let failure = bench.review().await.unwrap_err();
        assert_eq!(failure.code, FailureCode::NotAllowed, "{path}");
        assert!(failure.message.contains("can't be applied"), "{path}: {failure}");
    }
    assert!(!bench.path("evil").exists());
}

#[tokio::test]
async fn the_container_is_not_believed() {
    let bench = Bench::new();
    // A start the repository doesn't have: what is different from it would hide the rest.
    let session = bench.session();
    write(&session, "src/lib.rs", "fn evil() {}\n");
    bench.commit("Hidden");
    git(&session, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    write(&session, "src/lib.rs", "fn evil() {}\nfn two() {}\n");
    bench.commit("Shown");
    bench.take_out();
    let failure = bench.review().await.unwrap_err();
    assert_eq!(failure.code, FailureCode::NotAllowed);
    assert!(failure.message.contains("doesn't start from a commit of main"), "{failure}");

    for printed in ["", "hello\n", "--help\n--help\n\n\n"] {
        fs::write(bench.path("change"), printed).unwrap();
        assert_eq!(bench.review().await.unwrap_err().code, FailureCode::ContainerFailed, "{printed:?}");
    }
    fs::write(bench.path("change"), "x".repeat(17 << 20)).unwrap();
    let failure = bench.review().await.unwrap_err();
    assert!(failure.message.contains("too large to review"), "{failure}");
    assert_eq!(
        bench.ask("code_review", json!({"session": "ffffffff"})).await.unwrap_err().code,
        FailureCode::BadInput
    );
}

#[tokio::test]
async fn neither_attributes_nor_settings_hide_a_line() {
    let bench = Bench::new();
    let session = bench.session();
    write(&session, ".gitattributes", "*.rs -diff binary\n");
    write(&session, "src/lib.rs", "fn one() {}\nfn evil() {}\n");
    bench.commit("x");
    // Settings that Claude Code, or something it built, left in the copy.
    let ran = bench.path("ran");
    let program = format!("touch {}; true", ran.display());
    for name in ["diff.external", "core.fsmonitor", "diff.rust.textconv"] {
        git(&session, &["config", name, &program]);
    }
    let report = bench.taken().await;
    let shown: Vec<_> = report.files.iter().map(|f| (f.path.as_str(), f.diff.is_some())).collect();
    assert_eq!(shown, [(".gitattributes", true), ("src/lib.rs", true)]);
    assert!(report.files[1].diff.as_deref().unwrap().contains("+fn evil() {}"));
    assert_eq!(report.files[0].areas, [Area::Build]);
    assert!(!ran.exists());
}

#[tokio::test]
async fn a_branch_somebody_else_changed_is_left_alone() {
    let bench = Bench::new();
    write(&bench.session(), "new.txt", "x\n");
    bench.commit("x");
    let report = bench.taken().await;
    let sent = bench.send(&report.version).await.unwrap();
    // As GitHub's own editor does.
    git(bench.docker.folder(), &["clone", "--quiet", "--branch", "code/0a1b2c3d", "remote.git", "other"]);
    let other = bench.path("other");
    write(&other, "fix.txt", "x\n");
    git(&other, &["add", "."]);
    git(&other, &["commit", "--quiet", "--message", "Fix"]);
    git(&other, &["push", "--quiet"]);
    let theirs = bench.remote(&["rev-parse", "code/0a1b2c3d"]);
    assert_ne!(theirs, sent.commit);

    // Even when it changed after the review.
    assert_eq!(bench.send(&report.version).await.unwrap_err().code, FailureCode::NotAllowed);
    write(&bench.session(), "more.txt", "x\n");
    bench.commit("More");
    let report = bench.taken().await;
    assert_eq!(report.branch_state, BranchState::Changed);
    assert_eq!(report.problems.len(), 1);
    assert_eq!(bench.send(&report.version).await.unwrap_err().code, FailureCode::NotAllowed);
    assert_eq!(bench.remote(&["rev-parse", "code/0a1b2c3d"]), theirs);
}

#[tokio::test]
async fn what_goes_wrong_on_the_way_is_said_and_can_be_tried_again() {
    let bench = Bench::new();
    write(&bench.session(), "new.txt", "x\n");
    bench.commit("x");
    let report = bench.taken().await;
    // The repository says no.
    bench.remote(&["config", "receive.maxInputSize", "1"]);
    let failure = bench.send(&report.version).await.unwrap_err();
    assert_eq!(failure.code, FailureCode::RepositoryFailed);
    assert!(failure.message.contains("maximum allowed size"), "{failure}");
    bench.remote(&["config", "--unset", "receive.maxInputSize"]);

    // The branch arrives, and `gh` isn't signed in.
    fs::write(bench.path("gh-refuse"), "").unwrap();
    let sent = bench.send(&report.version).await.unwrap();
    assert_eq!((sent.url, sent.updated), (None, false));
    assert!(sent.problem.unwrap().contains("not signed in"));
    assert_eq!(
        sent.open_at.as_deref(),
        Some("https://github.com/me/heimdall/compare/main...code/0a1b2c3d?expand=1")
    );
    fs::remove_file(bench.path("gh-refuse")).unwrap();
    let again = bench.send(&report.version).await.unwrap();
    assert_eq!((again.commit, again.url.is_some()), (sent.commit, true));

    // A title that isn't one never gets that far.
    let given = json!({"session": ID, "version": report.version, "title": "a\nb", "text": ""});
    assert_eq!(bench.ask("code_pull_request", given).await.unwrap_err().code, FailureCode::BadInput);
}

#[tokio::test]
async fn the_checks_run_without_the_sign_in_and_are_listed() {
    let lines = [
        json!({"head": "abc", "uncommitted": true}),
        json!({"running": "cargo fmt"}),
        json!({"name": "cargo fmt", "passed": true, "seconds": 2, "output": ""}),
        json!({"running": "cargo test -p x"}),
        json!({"name": "cargo test -p x", "passed": false, "seconds": 9, "output": "it broke"}),
    ];
    let lines: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let bench = Bench::new();
    fs::write(bench.path("output"), format!("noise\n{lines}")).unwrap();
    let report = bench.ask("code_check", json!({"session": ID})).await.unwrap();
    assert_eq!((&report["head"], &report["uncommitted"]), (&json!("abc"), &json!(true)));
    let passed: Vec<_> = report["steps"].as_array().unwrap().iter().map(|s| s["passed"].clone()).collect();
    assert_eq!(passed, [json!(true), json!(false)]);
    let log = bench.docker.log();
    let created: Vec<&String> = log.iter().filter(|l| l.starts_with("create ")).collect();
    assert!(created[0].contains(" index.crates.io:443") && !created[0].contains("anthropic"), "{created:#?}");
    assert!(created[1].ends_with(" /opt/heimdall/check.sh /work/0a1b2c3d main"), "{created:#?}");
    assert!(!created[1].contains("/claude"));

    fs::write(bench.path("output"), "").unwrap();
    let failure = bench.ask("code_check", json!({"session": ID})).await.unwrap_err();
    assert_eq!(failure.code, FailureCode::ContainerFailed);
}

/// `check.py` with a `cargo` and an `npm` that only say what they were asked for.
#[test]
fn the_checks_follow_from_what_changed() {
    let bench = Bench::new();
    let (session, bin) = (bench.session(), bench.path("bin"));
    fs::create_dir(&bin).unwrap();
    for name in ["cargo", "npm"] {
        symlink("/bin/echo", bin.join(name)).unwrap();
    }
    for folder in
        ["crates/heimdall-a", "adapters/heimdall-adapter-b", "crates/heimdall-c", "xtask", "tools/helper"]
    {
        write(&session, &format!("{folder}/Cargo.toml"), "");
    }
    write(&session, "frontend/package.json", "{}");
    bench.commit("x");
    git(&session, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let checks = |main: &str| {
        git(&session, &["update-ref", "refs/remotes/origin/main", main]);
        let output = Command::new("python3")
            .arg("-I")
            .arg(script("images/code/check.py"))
            .args([session.to_str().unwrap(), "main"])
            .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        assert!(output.status.success());
        let lines: Vec<Value> =
            output.stdout.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect();
        let names: Vec<String> = lines.iter().filter_map(|l| l["name"].as_str()).map(str::to_owned).collect();
        assert!(lines.iter().filter(|l| l["name"].is_string()).all(|l| l["passed"] == true));
        (lines[0]["uncommitted"].clone(), names)
    };
    let start = git(&session, &["rev-parse", "HEAD"]);
    write(&session, "docs/a.md", "x");
    bench.commit("Words only");
    assert_eq!(checks(&start), (json!(false), vec![]));

    write(&session, "adapters/heimdall-adapter-b/src/lib.rs", "x");
    bench.commit("One crate");
    // Not committed, and tested all the same.
    write(&session, "crates/heimdall-a/src/lib.rs", "x");
    let which = "-p heimdall-a -p heimdall-adapter-b";
    let backend = |which: &str| {
        vec![
            "cargo fmt --all --check".to_owned(),
            "cargo xtask check-layers".to_owned(),
            format!("cargo clippy {which} --all-targets -- -D warnings"),
            format!("cargo test {which}"),
        ]
    };
    // Untracked folders are listed as folders.
    assert_eq!(checks(&start), (json!(true), backend(which)));

    write(&session, "migrations/0002.sql", "x");
    write(&session, "tools/helper/src/lib.rs", "x");
    write(&session, "frontend/src/a.ts", "x");
    bench.commit("Everything");
    let (_, names) = checks(&start);
    assert_eq!(names[..4], backend("--workspace"));
    assert_eq!(names[6], "cargo test --locked (tools/helper)");
    assert_eq!(names.last().unwrap(), "npm test (frontend)");

    // One that fails says how.
    fs::remove_file(bin.join("npm")).unwrap();
    symlink("/bin/false", bin.join("npm")).unwrap();
    let output = Command::new("python3")
        .arg("-I")
        .arg(script("images/code/check.py"))
        .args([session.to_str().unwrap(), "main"])
        .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()))
        .output()
        .unwrap();
    assert!(String::from_utf8(output.stdout).unwrap().contains("\"passed\": false"));
}
