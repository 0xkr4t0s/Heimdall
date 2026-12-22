//! A `docker` that only writes down what it was asked for (`tests/fake-docker.sh`).
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use heimdall_helper::actions::Actions;
use heimdall_helper::settings::Settings;
use tokio::time::{sleep, timeout};

pub struct FakeDocker {
    folder: tempfile::TempDir,
}

impl FakeDocker {
    pub fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-docker.sh");
        // A link and not a copy: a file that was just written can't always be run.
        std::os::unix::fs::symlink(script, folder.path().join("docker")).unwrap();
        Self { folder }
    }

    pub fn folder(&self) -> &Path {
        self.folder.path()
    }

    pub fn program(&self) -> PathBuf {
        self.folder.path().join("docker")
    }

    pub fn with(self, name: &str, content: &str) -> Self {
        fs::write(self.folder.path().join(name), content).unwrap();
        self
    }

    /// Prints what the test container prints when it is sealed.
    pub fn sealed(self) -> Self {
        self.with("output", &"held\tIt holds\n".repeat(11))
    }

    pub fn settings(&self) -> Settings {
        Settings { docker: Some(self.program()), ..Default::default() }
    }

    pub fn actions(&self, settings: &Settings) -> Arc<Actions> {
        Arc::new(Actions::new(settings, self.folder.path(), "run"))
    }

    pub fn log(&self) -> Vec<String> {
        let text = fs::read_to_string(self.folder.path().join("log")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// The lines a subscription's container was handed.
    pub fn asked_of_it(&self) -> Vec<serde_json::Value> {
        let text = fs::read_to_string(self.folder.path().join("asked")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// Waits until `docker` was asked for something that starts with `start`.
    pub async fn asked(&self, start: &str) {
        let asked = async {
            while !self.log().iter().any(|l| l.starts_with(start)) {
                sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(Duration::from_secs(20), asked)
            .await
            .unwrap_or_else(|_| panic!("no `{start}` in {:#?}", self.log()));
    }

    /// Every container and network that was made, by name, and whether it was removed afterwards.
    pub fn made(&self) -> Vec<(String, bool)> {
        let log = self.log();
        let made = log.iter().enumerate().filter_map(|(at, line)| {
            let words: Vec<&str> = line.split(' ').collect();
            let (name, remove) = match words[..] {
                ["network", "create", .., name] => (name, "network rm "),
                ["create", ..] => {
                    (words[words.iter().position(|w| *w == "--name")? + 1], "rm --force --volumes ")
                }
                _ => return None,
            };
            Some((name.to_owned(), log[at..].contains(&format!("{remove}{name}"))))
        });
        made.collect()
    }
}
