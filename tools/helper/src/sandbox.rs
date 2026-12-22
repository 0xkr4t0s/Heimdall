//! How every container is started: sealed. It has no rights, no folder of the computer, limits on
//! memory, processors, processes and time, and a network with one other machine on it: the proxy, which
//! passes on connections to the hosts the action names (`images/proxy.rs`).
//!
//! Each run gets a network of its own and leaves nothing behind but what it wrote to a volume of the
//! helper (`volumes.rs`), when the action gives it one. If the helper is killed in the middle, the next
//! one removes what is left before it starts its first container.

use std::path::Path;
use std::time::Duration;

use heimdall_helper_protocol::action::Limits;
use heimdall_helper_protocol::{Failure, FailureCode};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{OnceCell, Semaphore, SemaphorePermit, mpsc};
use tokio::time::{Instant, timeout, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::docker::Docker;
use crate::images::{Image, PROXY};
use crate::program::last_words;
use crate::volumes::Volume;

/// On everything a helper starts, with a value that tells helpers apart.
const LABEL: &str = "io.heimdall.helper";
/// The first build downloads its base images; those of the coding container are large.
const BUILD_TIME: Duration = Duration::from_secs(45 * 60);
const PROXY_TIME: Duration = Duration::from_secs(30);
/// A longer line of a container's output is cut.
const LINE: usize = 64 * 1024;
/// The most a container's raw output is passed on in at once.
const PIECE: usize = 32 * 1024;
const LAST_WORDS: usize = 4 * 1024;

/// What a container is started for.
#[derive(Debug)]
pub struct Job<'a> {
    pub image: &'static Image,
    /// What runs in it, when the image doesn't say.
    pub command: &'a [&'a str],
    /// `name=value` for its environment.
    pub env: Vec<String>,
    /// The `host:port` it may reach through the proxy.
    pub hosts: &'a [&'a str],
    pub limits: &'a Limits,
    /// The volumes it gets, and where.
    pub volumes: &'a [(&'a Volume, &'static str)],
}

/// What a run reports on its way.
#[derive(Debug, PartialEq, Eq)]
pub enum Said {
    /// By the helper, about its progress.
    Note(&'static str),
    /// The container runs.
    Started,
    /// A line of the container's output.
    Line(String),
    /// The container's output as it is, when its input is open.
    Raw(Vec<u8>),
}

/// The bytes for a container's stdin. It is closed when the sender is dropped.
pub type Input = mpsc::Receiver<Vec<u8>>;

#[derive(Debug)]
pub struct Sandbox {
    docker: Docker,
    limits: Limits,
    owner: String,
    slots: Semaphore,
    /// Apart from `slots`: a coding session runs for hours and must not keep other work out.
    code_slot: Semaphore,
    swept: OnceCell<()>,
}

fn failed(message: impl Into<String>) -> Failure {
    Failure::new(FailureCode::ContainerFailed, message)
}

/// Cancelling, and a time limit.
struct Stop<'a> {
    cancel: &'a CancellationToken,
    at: Instant,
}

impl Stop<'_> {
    fn check(&self) -> Result<(), Failure> {
        if self.cancel.is_cancelled() {
            return Err(Failure::new(FailureCode::Cancelled, "cancelled"));
        }
        if Instant::now() >= self.at {
            return Err(Failure::new(
                FailureCode::TimedOut,
                "it took longer than the helper's settings allow",
            ));
        }
        Ok(())
    }

    /// `work`, dropped when it is time to stop.
    async fn or<T>(&self, work: impl Future<Output = Result<T, Failure>>) -> Result<T, Failure> {
        self.check()?;
        let done = tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            done = timeout_at(self.at, work) => done.ok(),
        };
        match done {
            Some(done) => done,
            None => Err(self
                .check()
                .err()
                .unwrap_or_else(|| Failure::new(FailureCode::TimedOut, "it took too long"))),
        }
    }
}

impl Sandbox {
    /// `folder` is the helper's own, and `purpose` tells its programs apart: each removes only what
    /// it left behind itself.
    pub fn new(docker: Docker, limits: Limits, folder: &Path, purpose: &str) -> Self {
        let owner = Sha256::digest(folder.as_os_str().as_encoded_bytes());
        Self {
            owner: format!("{purpose}-{}", &hex::encode(owner)[..16]),
            slots: Semaphore::new(limits.at_once as usize),
            code_slot: Semaphore::new(1),
            docker,
            limits,
            swept: OnceCell::new(),
        }
    }

    pub fn docker(&self) -> &Docker {
        &self.docker
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// How many jobs run now.
    pub fn running(&self) -> u32 {
        self.limits.at_once.saturating_sub(u32::try_from(self.slots.available_permits()).unwrap_or(u32::MAX))
    }

    /// The right to run one more container, or `Busy`.
    pub fn slot(&self) -> Result<SemaphorePermit<'_>, Failure> {
        self.slots.try_acquire().map_err(|_| {
            Failure::new(FailureCode::Busy, "as many containers as the helper's settings allow are running")
        })
    }

    /// The right to run one more container, as soon as there is one.
    pub async fn next_slot(&self, cancel: &CancellationToken) -> Result<SemaphorePermit<'_>, Failure> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Failure::new(FailureCode::Cancelled, "cancelled")),
            slot = self.slots.acquire() => {
                slot.map_err(|e| Failure::new(FailureCode::Internal, e.to_string()))
            }
        }
    }

    /// The right to run the coding container, or `Busy`.
    pub fn code_slot(&self) -> Result<SemaphorePermit<'_>, Failure> {
        self.code_slot.try_acquire().map_err(|_| {
            Failure::new(FailureCode::Busy, "a coding session or its checks are running; stop that first")
        })
    }

    /// Tells this helper's things apart from those of another, or of another folder.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Runs `job` to its end. With `input` its stdin is open and its output is passed on as it is.
    /// Whatever that end is, everything it started is gone afterwards, so this must be stopped with
    /// `cancel` and not by dropping it.
    pub async fn run(
        &self,
        _slot: &SemaphorePermit<'_>,
        job: &Job<'_>,
        input: Option<Input>,
        cancel: &CancellationToken,
        said: &mpsc::Sender<Said>,
    ) -> Result<(), Failure> {
        self.docker.version().await?;
        self.tidy().await?;
        let build = Stop { cancel, at: Instant::now() + BUILD_TIME };
        for image in [&PROXY, job.image] {
            build.or(self.build(image, said)).await?;
        }
        let name = format!("heimdall-helper-{}", hex::encode(rand::random::<[u8; 6]>()));
        let limit = Duration::from_secs(job.limits.timeout_s.into());
        let result = self.sealed(&name, job, input, &Stop { cancel, at: Instant::now() + limit }, said).await;
        self.remove(&name).await;
        result
    }

    /// Removes what an earlier helper left behind when it was killed. Does so once.
    pub async fn tidy(&self) -> Result<(), Failure> {
        self.swept.get_or_try_init(|| self.sweep()).await.map(|_| ())
    }

    async fn sweep(&self) -> Result<(), Failure> {
        let label = format!("label={LABEL}={}", self.owner);
        for (list, remove) in [
            (["ps", "--all", "--quiet", "--filter", &label], ["rm", "--force", "--volumes"].as_slice()),
            (["network", "ls", "--quiet", "--filter", &label], &["network", "rm"]),
        ] {
            let found = self.docker.text(&list).await?;
            let found: Vec<&str> = found.split_whitespace().collect();
            if !found.is_empty() {
                self.docker.text(&[remove, &found].concat()).await?;
            }
        }
        Ok(())
    }

    /// Builds `image` unless this version of it is there.
    async fn build(&self, image: &Image, said: &mpsc::Sender<Said>) -> Result<(), Failure> {
        let tag = image.tag();
        if self.docker.text(&["image", "inspect", "--format", "{{.Id}}", &tag]).await.is_ok() {
            return Ok(());
        }
        let _ = said.send(Said::Note("Building an image, which takes a few minutes the first time")).await;
        let folder = tempfile::tempdir().map_err(|e| failed(format!("no temporary folder: {e}")))?;
        for (name, content) in image.files {
            std::fs::write(folder.path().join(name), content)
                .map_err(|e| failed(format!("can't write: {e}")))?;
        }
        let context = folder.path().to_string_lossy();
        // Without a time limit of its own: `run` has one.
        let built = self.docker.output(&["build", "--quiet", "--tag", &tag, &context], Duration::MAX).await?;
        if built.status.success() {
            return Ok(());
        }
        Err(failed(format!("the image couldn't be built: {}", last_words(&built.stderr))))
    }

    /// The commands that make something are never dropped halfway: Docker could finish one after
    /// `remove` had looked for it.
    async fn sealed(
        &self,
        name: &str,
        job: &Job<'_>,
        input: Option<Input>,
        stop: &Stop<'_>,
        said: &mpsc::Sender<Said>,
    ) -> Result<(), Failure> {
        let (inside, outside, proxy) = (format!("{name}-in"), format!("{name}-out"), format!("{name}-proxy"));
        let label = format!("{LABEL}={}", self.owner);
        // `isolated` leaves the computer itself without an address on the network.
        let isolated = "com.docker.network.bridge.gateway_mode_ipv4=isolated";
        let network = ["network", "create", "--driver", "bridge", "--ipv6=false", "--label", &label];
        stop.check()?;
        self.docker.text(&[&network[..], &["--internal", "--opt", isolated, &inside]].concat()).await?;
        // Containers on this one can't reach each other.
        let apart = "com.docker.network.bridge.enable_icc=false";
        self.docker.text(&[&network[..], &["--opt", apart, &outside]].concat()).await?;

        stop.check()?;
        // Two threads for each of its connections.
        let limits = ["--memory=128m", "--memory-swap=128m", "--cpus=1", "--pids-limit=450"];
        let tag = PROXY.tag();
        let create =
            [&sealed(&label)[..], &limits, &["--name", &proxy, "--network", &outside, &tag]].concat();
        self.docker.text(&[&create[..], job.hosts].concat()).await?;
        self.docker.text(&["network", "connect", "--alias", "proxy", &inside, &proxy]).await?;
        let mut proxy = self.docker.start(&["start", "--attach", &proxy])?;
        stop.or(ready(&mut proxy)).await?;

        stop.check()?;
        let memory = format!("--memory={}m", job.limits.memory_mb);
        let swap = format!("--memory-swap={}m", job.limits.memory_mb);
        let cpus = format!("--cpus={}", job.limits.cpus);
        let processes = format!("--pids-limit={}", job.limits.processes);
        let scratch = format!("--tmpfs=/tmp:rw,nosuid,nodev,size={}m,mode=1777", job.limits.scratch_mb);
        let limits = [memory.as_str(), &swap, &cpus, &processes, &scratch];
        let mut env: Vec<String> = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
            .map(|name| format!("--env={name}=http://proxy:8080"))
            .into();
        env.extend(job.env.iter().map(|e| format!("--env={e}")));
        let env: Vec<&str> = env.iter().map(String::as_str).collect();
        let volumes: Vec<String> = job.volumes.iter().map(|(volume, at)| volume.mount(at)).collect();
        let volumes: Vec<&str> = volumes.iter().map(String::as_str).collect();
        let open: &[&str] = if input.is_some() { &["--interactive"] } else { &[] };
        let tag = job.image.tag();
        let last = ["--init", "--name", name, "--network", &inside, &tag];
        let create = [&sealed(&label)[..], &limits, &env, &volumes, open, &last, job.command];
        self.docker.text(&create.concat()).await?;
        let mut container = self.docker.start_with(&[&["start", "--attach"], open, &[name]].concat())?;
        let _ = said.send(Said::Started).await;
        let stdin = container.stdin.take();
        match (input, stdin) {
            (Some(input), Some(stdin)) => {
                stop.or(async {
                    tokio::pin! {
                        let end = follow(container, said, true);
                    }
                    tokio::select! {
                        ended = &mut end => ended,
                        () = feed(stdin, input) => end.await,
                    }
                })
                .await
            }
            _ => stop.or(follow(container, said, false)).await,
        }
        // `proxy` is held until here: its output has somewhere to go as long as it runs.
    }

    /// Removes everything `sealed` may have made. There is nobody to hand a failure to; what is left is
    /// removed by the next helper.
    async fn remove(&self, name: &str) {
        let containers = [name, &format!("{name}-proxy")].map(str::to_owned);
        let networks = [format!("{name}-in"), format!("{name}-out")];
        for (remove, names) in
            [(["rm", "--force", "--volumes"].as_slice(), &containers), (&["network", "rm"], &networks)]
        {
            for name in names {
                match self.docker.text(&[remove, &[name]].concat()).await {
                    Err(e)
                        if !e.message.to_lowercase().contains("not found")
                            && !e.message.contains("No such") =>
                    {
                        eprintln!("{name} couldn't be removed: {e}");
                    }
                    _ => {}
                }
            }
        }
    }
}

/// `docker create` with what holds for every container. There is no way to add a folder: a [`Volume`] is
/// one of the helper's own.
fn sealed(label: &str) -> [&str; 16] {
    [
        "create",
        "--label",
        label,
        "--pull=never",
        "--user=65534:65534",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--read-only",
        // No shared memory, which would be a place to write outside the limit.
        "--ipc=none",
        // The search domain of the computer's own network is none of its business.
        "--dns-search=.",
        "--log-driver=none",
        "--restart=no",
        "--no-healthcheck",
        "--stop-timeout=1",
        "--ulimit=core=0",
        "--ulimit=nofile=4096:4096",
    ]
}

/// Waits until the proxy says that it takes connections.
async fn ready(proxy: &mut Child) -> Result<(), Failure> {
    let stdout = proxy.stdout.as_mut().ok_or_else(|| failed("the proxy has no output"))?;
    let mut word = [0; 6];
    match timeout(PROXY_TIME, stdout.read_exact(&mut word)).await {
        Ok(Ok(_)) if &word == b"ready\n" => Ok(()),
        _ => Err(failed("the proxy of the container's network didn't start")),
    }
}

/// Passes `input` on to the container until either has ended, then closes the container's stdin.
async fn feed(mut stdin: ChildStdin, mut input: Input) {
    while let Some(bytes) = input.recv().await {
        if stdin.write_all(&bytes).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
}

/// Passes the container's output on until it ends: line by line, or as it is.
async fn follow(mut container: Child, said: &mpsc::Sender<Said>, raw: bool) -> Result<(), Failure> {
    let (Some(stdout), Some(mut stderr)) = (container.stdout.take(), container.stderr.take()) else {
        return Err(failed("the container has no output"));
    };
    let lines = async {
        let mut stdout = BufReader::with_capacity(PIECE, stdout);
        if raw {
            loop {
                let bytes = match stdout.fill_buf().await {
                    Ok(bytes) if !bytes.is_empty() => bytes.to_vec(),
                    _ => return,
                };
                stdout.consume(bytes.len());
                let _ = said.send(Said::Raw(bytes)).await;
            }
        }
        while let Ok(Some(line)) = next_line(&mut stdout).await {
            let _ = said.send(Said::Line(line)).await;
        }
    };
    let errors = async {
        let (mut kept, mut piece) = (Vec::new(), [0; 1024]);
        while let Ok(n @ 1..) = stderr.read(&mut piece).await {
            kept.extend_from_slice(&piece[..n]);
            kept.drain(..kept.len().saturating_sub(LAST_WORDS));
        }
        kept
    };
    let ((), errors) = tokio::join!(lines, errors);
    let status = container.wait().await.map_err(|e| failed(format!("the container was lost: {e}")))?;
    match status.code() {
        Some(0) => Ok(()),
        // What a container gets that uses more memory than its limit.
        Some(137) => Err(failed("the container was stopped, most likely because it needed more memory")),
        code => {
            let code = code.map_or_else(|| "a signal".to_owned(), |c| c.to_string());
            Err(failed(format!("the container ended with {code}: {}", last_words(&errors))))
        }
    }
}

/// The next line without its end, cut at [`LINE`] bytes; `None` at the end of the output.
async fn next_line(from: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut any = false;
    loop {
        let piece = from.fill_buf().await?;
        if piece.is_empty() {
            break;
        }
        any = true;
        let end = piece.iter().position(|b| *b == b'\n');
        let taken = &piece[..end.unwrap_or(piece.len())];
        line.extend_from_slice(&taken[..taken.len().min(LINE - line.len())]);
        let used = end.map_or(piece.len(), |end| end + 1);
        from.consume(used);
        if end.is_some() {
            break;
        }
    }
    Ok(any.then(|| String::from_utf8_lossy(&line).trim_end_matches('\r').to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_are_cut_and_never_lost() {
        let long = "x".repeat(LINE * 3);
        let text = format!("one\r\n\n{long}\nlast");
        let mut from = BufReader::with_capacity(1000, text.as_bytes());
        let mut lines = Vec::new();
        while let Some(line) = next_line(&mut from).await.unwrap() {
            lines.push(line);
        }
        assert_eq!(lines, ["one", "", &"x".repeat(LINE), "last"]);
    }

    #[test]
    fn no_container_is_started_with_a_folder_or_a_right() {
        let args = sealed("l").join(" ");
        for never in ["--volume", "--mount", "-v", "--privileged", "--cap-add", "--device", "host"] {
            assert!(!args.contains(never), "{never}");
        }
    }
}
