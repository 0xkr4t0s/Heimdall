//! The `docker` program. This and `git.rs` are the only places that start a process, always with a list
//! of arguments and never through a shell.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use heimdall_helper_protocol::{Failure, FailureCode};
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::program::{find, last_words};

/// Networks that keep the computer itself out came with this version.
const OLDEST: u32 = 28;
/// For a command that only asks Docker to do something.
const PATIENCE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct Docker {
    program: PathBuf,
}

fn unavailable(message: impl Into<String>) -> Failure {
    Failure::new(FailureCode::DockerUnavailable, message)
}

impl Docker {
    /// `chosen`, or the first `docker` in PATH or a usual place.
    pub fn find(chosen: Option<&Path>) -> Self {
        Self { program: find(chosen, "docker") }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    fn not_started(&self, error: &io::Error) -> Failure {
        if error.kind() == io::ErrorKind::NotFound {
            return unavailable("Docker isn't installed, or isn't where the helper looks for it");
        }
        unavailable(format!("{} can't be started: {error}", self.program.display()))
    }

    /// Starts `docker` and hands it over, with its output to be read.
    pub fn start(&self, args: &[&str]) -> Result<Child, Failure> {
        self.command(args).spawn().map_err(|e| self.not_started(&e))
    }

    /// [`Docker::start`] with its input open too.
    pub fn start_with(&self, args: &[&str]) -> Result<Child, Failure> {
        self.command(args).stdin(Stdio::piped()).spawn().map_err(|e| self.not_started(&e))
    }

    /// Runs `docker` to its end, however it ends.
    pub async fn output(&self, args: &[&str], patience: Duration) -> Result<Output, Failure> {
        match timeout(patience, self.command(args).output()).await {
            Ok(output) => output.map_err(|e| self.not_started(&e)),
            Err(_) => Err(unavailable("Docker doesn't answer")),
        }
    }

    /// What `docker` prints, or a failure with what it says went wrong.
    pub async fn text(&self, args: &[&str]) -> Result<String, Failure> {
        self.text_within(args, PATIENCE).await
    }

    /// [`Docker::text`] for a command that takes longer.
    pub async fn text_within(&self, args: &[&str], patience: Duration) -> Result<String, Failure> {
        let output = self.output(args, patience).await?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
        Err(Failure::new(FailureCode::ContainerFailed, format!("Docker: {}", last_words(&output.stderr))))
    }

    /// The Docker server's version, or why the helper can't use it.
    pub async fn version(&self) -> Result<String, Failure> {
        let output = self.output(&["version", "--format", "{{.Server.Version}}"], PATIENCE).await?;
        if !output.status.success() {
            return Err(unavailable(format!("Docker isn't running ({})", last_words(&output.stderr))));
        }
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        match version.split('.').next().and_then(|major| major.parse::<u32>().ok()) {
            Some(major) if major >= OLDEST => Ok(version),
            _ => Err(unavailable(format!("Docker {version} is too old; the helper needs {OLDEST} or newer"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_missing_docker_is_said() {
        let docker = Docker::find(Some(Path::new("/nowhere/docker")));
        let failure = docker.version().await.unwrap_err();
        assert_eq!(failure.code, FailureCode::DockerUnavailable);
        assert!(failure.message.contains("isn't installed"), "{failure}");
    }
}
