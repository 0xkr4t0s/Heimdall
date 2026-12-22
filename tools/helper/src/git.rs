//! The operator's own `git` and `gh`, for what leaves the coding container (AI-016). As with `docker`,
//! always a list of arguments and never a shell.
//!
//! What happens on this computer ([`Git::local`]) reads no settings but the ones given here. What goes to
//! the repository ([`Git::remote`]) reads the operator's, because their access to it is configured there.
//! Neither runs a hook.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use heimdall_helper_protocol::{Failure, FailureCode};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::program::{find, last_words};
use crate::settings::CodeSettings;

/// For work on this computer. A change is small beside what Git is made for.
const LOCAL: Duration = Duration::from_secs(2 * 60);
/// For copying the whole source, on a slow line.
const REMOTE: Duration = Duration::from_secs(15 * 60);
/// The tree without a file in it, which Git always knows. Taking attributes from there keeps a change
/// from hiding its own lines with a `.gitattributes`.
const NOTHING: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Debug, Clone)]
pub struct Git {
    git: PathBuf,
    gh: PathBuf,
}

fn failed(message: impl Into<String>) -> Failure {
    Failure::new(FailureCode::RepositoryFailed, message)
}

/// What the program printed, or a failure with its last words.
pub fn text(output: &Output) -> Result<String, Failure> {
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    Err(failed(format!("Git: {}", last_words(&output.stderr))))
}

/// `program` without the Git settings this process may have been started with, but those in `keep`.
fn command(program: &Path, keep: &[&str]) -> Command {
    let mut command = Command::new(program);
    for (name, _) in std::env::vars_os() {
        let known = name.to_string_lossy();
        if known.starts_with("GIT_") && !keep.iter().any(|k| known.starts_with(k)) {
            command.env_remove(&name);
        }
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    command
}

async fn run(mut command: Command, input: &[u8], patience: Duration, name: &str) -> Result<Output, Failure> {
    if !input.is_empty() {
        command.stdin(Stdio::piped());
    }
    let missing = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => failed(format!("`{name}` isn't installed on this computer")),
        _ => failed(format!("`{name}` can't be started: {e}")),
    };
    let mut child = command.spawn().map_err(missing)?;
    let stdin = child.stdin.take();
    let feed = async {
        if let Some(mut stdin) = stdin {
            // One that ends early says why itself.
            let _ = stdin.write_all(input).await;
        }
    };
    let both = async { tokio::join!(feed, child.wait_with_output()).1 };
    match timeout(patience, both).await {
        Ok(output) => output.map_err(|e| failed(format!("`{name}` was lost: {e}"))),
        Err(_) => Err(failed(format!("`{name}` took too long"))),
    }
}

impl Git {
    pub fn new(settings: &CodeSettings) -> Self {
        Self { git: find(settings.git.as_deref(), "git"), gh: find(settings.gh.as_deref(), "gh") }
    }

    /// Runs `git` in `folder` without anyone's settings, with `input` for its stdin.
    pub async fn local(
        &self,
        folder: &Path,
        env: &[(&str, &OsStr)],
        args: &[&str],
        input: &[u8],
    ) -> Result<Output, Failure> {
        let mut command = command(&self.git, &[]);
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_ATTR_SOURCE", NOTHING)
            .env("GIT_DIR", folder)
            .envs(env.iter().copied())
            .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
            // A name that a Mac or Windows would read as `.git` is refused too.
            .args(["-c", "core.protectHFS=true", "-c", "core.protectNTFS=true"])
            .args(args);
        run(command, input, LOCAL, "git").await
    }

    /// Runs `git` in `folder` with the operator's settings, and so with their access to the repository.
    /// It can't ask for a password: nobody sits at this terminal.
    pub async fn remote(&self, folder: &Path, args: &[&str]) -> Result<Output, Failure> {
        let mut command = command(&self.git, &["GIT_CONFIG", "GIT_SSH"]);
        command
            .env("GIT_DIR", folder)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
            .args(["-c", "push.recurseSubmodules=no", "-c", "push.followTags=false"])
            .args(args);
        run(command, b"", REMOTE, "git").await
    }

    /// Asks GitHub's API with the sign-in of `gh`.
    pub async fn github(
        &self,
        host: &str,
        args: &[&str],
        input: &[u8],
    ) -> Result<serde_json::Value, Failure> {
        let mut command = command(&self.gh, &[]);
        command
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .current_dir(std::env::temp_dir())
            .args(["api", "--hostname", host])
            .args(args);
        let output = run(command, input, LOCAL, "gh").await?;
        if !output.status.success() {
            return Err(failed(format!("gh: {}", last_words(&output.stderr))));
        }
        serde_json::from_slice(&output.stdout).map_err(|_| failed("gh: its answer can't be read"))
    }
}
