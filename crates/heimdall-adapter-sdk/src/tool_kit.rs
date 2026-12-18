//! Running a bundled CLI tool from a tool adapter (04 §6): port of `adapters/tool_kit.py`. This is
//! the one place in the workspace that starts a process (`clippy.toml`, 02 §5.1 rule 2).
//!
//! [`run_tool`] starts the tool in its own process group with exactly the environment it is given
//! (build it with [`crate::tool_env`]), streams stdout lines to a callback, keeps the tail of stderr,
//! and kills the whole group when the run is cancelled or the tool exits, so children (ffmpeg under
//! yt-dlp) die with it.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use heimdall_core::AdapterError;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::context::RunContext;
use crate::pystr;

/// Bytes of stderr kept.
pub const STDERR_KEEP: usize = 64 * 1024;
/// How often cancellation is checked while the tool runs (04 §3 rule 5: at most 10 s).
pub const CHECK_EVERY: Duration = Duration::from_secs(2);
/// After stdout closes, how long the tool may take to exit before it is killed.
pub const EXIT_GRACE: Duration = Duration::from_secs(10);
/// Stdout lines kept for [`ToolRun::stdout_tail`].
const STDOUT_KEEP_LINES: usize = 50;
/// How long the stderr reader gets after the tool is gone.
const STDERR_WAIT: Duration = Duration::from_secs(5);

/// How a tool run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRun {
    /// The exit code; minus the signal number when a signal ended it (Python's `returncode`).
    pub returncode: i32,
    /// The last 50 stdout lines.
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub cancelled: bool,
}

/// Where and with what a tool runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOptions {
    /// The tool's whole environment: nothing of the worker's is inherited.
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
}

fn command(argv: &[String], env: &BTreeMap<String, String>) -> Result<Command, AdapterError> {
    let (program, args) = argv.split_first().ok_or_else(|| AdapterError::invalid_input("no tool to run"))?;
    // The one place in the workspace that starts a process (02 §5.1 rule 2).
    #[allow(clippy::disallowed_methods)]
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so its children die with it.
        .process_group(0)
        .kill_on_drop(true);
    Ok(cmd)
}

fn returncode(status: ExitStatus) -> i32 {
    status.code().or_else(|| status.signal().map(|s| -s)).unwrap_or(0)
}

/// [`run_tool_lines`] without a line callback.
pub async fn run_tool(
    ctx: &dyn RunContext,
    argv: &[String],
    options: &ToolOptions,
) -> Result<ToolRun, AdapterError> {
    run_tool_lines(ctx, argv, options, |_line| async { Ok(()) }).await
}

/// Runs the tool to its end, or until the run is cancelled. Each stdout line (decoded with
/// replacement characters, trailing whitespace removed) goes to `on_line` as it arrives; an error
/// from it stops the tool and is returned. A tool that can't be started is `SourceUnavailable`.
pub async fn run_tool_lines<F, Fut>(
    ctx: &dyn RunContext,
    argv: &[String],
    options: &ToolOptions,
    mut on_line: F,
) -> Result<ToolRun, AdapterError>
where
    F: FnMut(String) -> Fut + Send,
    Fut: Future<Output = Result<(), AdapterError>> + Send,
{
    let mut cmd = command(argv, &options.env)?;
    if let Some(cwd) = &options.cwd {
        cmd.current_dir(cwd);
    }
    let mut child = cmd.spawn().map_err(|e| {
        AdapterError::source_unavailable(format!("{} could not start: {}", argv[0], e.kind()))
    })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        kill(&mut child).await;
        return Err(AdapterError::source_unavailable(format!("{} has no output pipes", argv[0])));
    };
    let stderr_task = tokio::spawn(read_tail(stderr));
    let mut reader = BufReader::new(stdout);
    let mut tail: VecDeque<String> = VecDeque::with_capacity(STDOUT_KEEP_LINES);
    let mut cancelled = false;
    let mut finished = false;
    let mut buf = Vec::new();
    let mut failure = None;
    loop {
        if ctx.cancelled().is_set() {
            cancelled = true;
            break;
        }
        // Bytes read before a timeout stay in `buf` for the next round.
        match tokio::time::timeout(CHECK_EVERY, reader.read_until(b'\n', &mut buf)).await {
            Err(_) => continue,
            Ok(Err(_)) | Ok(Ok(0)) if buf.is_empty() => {
                finished = true;
                break;
            }
            Ok(Err(_)) | Ok(Ok(_)) => {}
        }
        let line = String::from_utf8_lossy(&buf).trim_end_matches(pystr::is_space).to_owned();
        buf.clear();
        if tail.len() == STDOUT_KEEP_LINES {
            tail.pop_front();
        }
        tail.push_back(line.clone());
        if let Err(e) = on_line(line).await {
            failure = Some(e);
            break;
        }
    }
    // Closing stdout comes just before the exit; killing it then would turn success into failure.
    let mut status = None;
    if finished {
        status = tokio::time::timeout(EXIT_GRACE, child.wait()).await.ok().and_then(Result::ok);
    }
    if status.is_none() {
        status = child.try_wait().ok().flatten();
    }
    if status.is_none() {
        kill(&mut child).await;
        status = child.wait().await.ok();
    }
    let stderr_tail = match tokio::time::timeout(STDERR_WAIT, stderr_task).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    if let Some(e) = failure {
        return Err(e);
    }
    Ok(ToolRun {
        returncode: status.map(returncode).unwrap_or(0),
        stdout_tail: tail.into_iter().collect::<Vec<_>>().join("\n"),
        stderr_tail,
        cancelled,
    })
}

/// `tool_version`: the first line a `--version`-style command prints. A tool that isn't installed
/// or exits non-zero is `SourceUnavailable`; one that doesn't answer within `timeout` is `Timeout`.
pub async fn tool_version(
    argv: &[String],
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<String, AdapterError> {
    let program = argv.first().cloned().unwrap_or_default();
    let mut child = command(argv, env)?.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            AdapterError::source_unavailable(format!("{program} is not installed"))
        } else {
            AdapterError::source_unavailable(format!("{program} could not start: {}", e.kind()))
        }
    })?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let communicate = async {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let read_out = async {
            if let Some(s) = stdout.as_mut() {
                let _ = s.read_to_end(&mut out).await;
            }
        };
        let read_err = async {
            if let Some(s) = stderr.as_mut() {
                let _ = s.read_to_end(&mut err).await;
            }
        };
        tokio::join!(read_out, read_err);
        (out, child.wait().await)
    };
    let (out, status) = match tokio::time::timeout(timeout, communicate).await {
        Ok(done) => done,
        Err(_) => {
            kill(&mut child).await;
            let _ = child.wait().await;
            return Err(AdapterError::timeout(format!("{program} did not answer")));
        }
    };
    if !status.is_ok_and(|s| s.success()) {
        return Err(AdapterError::source_unavailable(format!("{program} does not start")));
    }
    let text = String::from_utf8_lossy(&out);
    Ok(first_line(pystr::strip(&text)).to_owned())
}

/// The first of `str.splitlines()`, or `""`.
fn first_line(text: &str) -> &str {
    let end = text
        .find(['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'])
        .unwrap_or(text.len());
    &text[..end]
}

async fn read_tail(mut stream: impl AsyncRead + Unpin) -> String {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 65536];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > STDERR_KEEP {
                    buf.drain(..buf.len() - STDERR_KEEP);
                }
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// `kill`: SIGKILL to the tool's process group, then to the tool. Errors (already gone) are
/// ignored.
pub async fn kill(child: &mut Child) {
    if let Some(pid) =
        child.id().and_then(|id| i32::try_from(id).ok()).and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.start_kill();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_splits_as_splitlines_does() {
        assert_eq!(first_line("tool 1.2\nmore"), "tool 1.2");
        assert_eq!(first_line("a\u{2028}b"), "a");
        assert_eq!(first_line("a\x1cb"), "a");
        assert_eq!(first_line(""), "");
    }
}
