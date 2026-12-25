//! Speech models made for one language (AI-019, ADR-0077): which there are, and fetching one.
//!
//! The general Whisper model can't write some languages down. A model listed here is fetched only when
//! the operator asks for it (`media_transcribe_language`), checked against the size and SHA-256 given
//! here, and kept in a cache that both adapters of this crate read.

use std::path::{Path, PathBuf};
use std::time::Duration;

use heimdall_adapter_sdk::reqwest::StatusCode;
use heimdall_adapter_sdk::reqwest::header::{CONTENT_RANGE, HeaderValue, RANGE, RETRY_AFTER};
use heimdall_adapter_sdk::{AdapterError, ErrorClass, HttpError, RunContext, check_public_url};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// The cache the models are kept in ([`RunContext::shared_cache_dir`]).
pub const STORE: &str = "speech_models";

/// A download may take this long in all; [`STALL`] ends one that stopped.
const WHOLE: Duration = Duration::from_secs(6 * 3600);
/// The wait for the next piece of an answer.
const STALL: Duration = Duration::from_secs(60);
/// How often a file is asked for again without a byte gained.
const TRIES: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// A CTranslate2 Whisper model for one language, as a repository on Hugging Face holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LanguageModel {
    /// Whisper's code for it.
    pub language: &'static str,
    /// The language's English name.
    pub title: &'static str,
    pub repo: &'static str,
    pub revision: &'static str,
    pub files: &'static [ModelFile],
}

/// The models there are. A language gets a line once its model was measured against the general one
/// (ADR-0077 says how), because a model that only claims the language is no better.
pub const MODELS: &[LanguageModel] = &[LanguageModel {
    language: "bn",
    title: "Bengali",
    repo: "IamSanjid/tugstugi_bengaliai-regional-asr_whisper-medium-ct2",
    revision: "0863fbe989cae9c9ace50beb33b980794528ae9d",
    files: &[
        ModelFile {
            name: "config.json",
            bytes: 8_115,
            sha256: "66405922f47151019e6444d77c63baf22f51c6f87f8ade31f6bd265676d7c4fc",
        },
        ModelFile {
            name: "preprocessor_config.json",
            bytes: 339,
            sha256: "a6a76d28c93edb273669eb9e0b0636a2bddbb1272c3261e47b7ca6dfdbac1b8d",
        },
        ModelFile {
            name: "tokenizer.json",
            bytes: 1_763_578,
            sha256: "54accbae1f0b1f80cbd0added8742cbb702f4f52e718176e463ecec6b754b102",
        },
        ModelFile {
            name: "vocabulary.json",
            bytes: 1_651_591,
            sha256: "c69af9b09d38409b51f7388a6b7938f4397d2208587497a9032b71690bd570e7",
        },
        ModelFile {
            name: "model.bin",
            bytes: 1_527_906_453,
            sha256: "d26988b2eedcac344624e59599144cf50c913b7f28de546981d38595595c776d",
        },
    ],
}];

/// A model as a result offers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Offer {
    pub language: &'static str,
    pub title: &'static str,
    pub bytes: u64,
    /// Whether it is on this machine already.
    pub installed: bool,
}

impl LanguageModel {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.bytes).sum()
    }

    /// The repository's own name, which a transcript gives as its model.
    pub fn name(&self) -> &'static str {
        self.repo.rsplit('/').next().unwrap_or(self.repo)
    }

    /// The weights' digest.
    pub fn sha256(&self) -> &'static str {
        self.files.iter().find(|f| f.name == "model.bin").map_or("", |f| f.sha256)
    }

    /// Its directory in the store: another revision is another directory.
    pub fn dir(&self, store: &Path) -> PathBuf {
        store.join(format!("{}-{:.12}", self.language, self.revision))
    }

    /// Whether every file is there, whole. [`fetch`] checked what is in them.
    pub fn installed(&self, store: &Path) -> bool {
        let dir = self.dir(store);
        self.files
            .iter()
            .all(|f| std::fs::metadata(dir.join(f.name)).is_ok_and(|m| m.is_file() && m.len() == f.bytes))
    }

    fn url(&self, base: &str, file: &ModelFile) -> String {
        format!("{}/{}/resolve/{}/{}", base.trim_end_matches('/'), self.repo, self.revision, file.name)
    }
}

pub fn offers(models: &[LanguageModel], store: Option<&Path>) -> Vec<Offer> {
    models
        .iter()
        .map(|m| Offer {
            language: m.language,
            title: m.title,
            bytes: m.bytes(),
            installed: store.is_some_and(|s| m.installed(s)),
        })
        .collect()
}

/// `1.5 GB`.
pub fn size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // shown with one decimal
    let bytes = bytes as f64;
    if bytes >= 1e9 { format!("{:.1} GB", bytes / 1e9) } else { format!("{:.0} MB", bytes / 1e6) }
}

/// How a download ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetched {
    Done,
    /// The run was cancelled. What arrived is kept, and the next run goes on from there.
    Cancelled,
}

fn disk(e: &std::io::Error) -> AdapterError {
    if e.kind() == std::io::ErrorKind::StorageFull {
        return AdapterError::not_configured("the disk is full: free some space, then start this again");
    }
    AdapterError::source_unavailable(format!("the speech model can't be stored: {}", e.kind()))
}

/// Downloads `model` into the store. A part left by an earlier run is continued. `to` is the progress
/// at the end of it.
pub async fn fetch(
    ctx: &dyn RunContext,
    model: &LanguageModel,
    base: &str,
    store: &Path,
    to: f64,
) -> Result<Fetched, AdapterError> {
    let dir = model.dir(store);
    let mut part = dir.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    tokio::fs::create_dir_all(&part).await.map_err(|e| disk(&e))?;
    let mut download = Download { ctx, model, base, done: 0, shown: None, to };
    for file in model.files {
        if download.file(&part.join(file.name), file).await? == Fetched::Cancelled {
            return Ok(Fetched::Cancelled);
        }
        download.done += file.bytes;
    }
    if dir.exists() {
        tokio::fs::remove_dir_all(&dir).await.map_err(|e| disk(&e))?;
    }
    tokio::fs::rename(&part, &dir).await.map_err(|e| disk(&e))?;
    remove_older(model, store).await?;
    Ok(Fetched::Done)
}

/// Removes what earlier revisions of the model left in the store.
async fn remove_older(model: &LanguageModel, store: &Path) -> Result<(), AdapterError> {
    let (dir, prefix) = (model.dir(store), format!("{}-", model.language));
    let mut entries = tokio::fs::read_dir(store).await.map_err(|e| disk(&e))?;
    while let Some(entry) = entries.next_entry().await.map_err(|e| disk(&e))? {
        if entry.path() != dir && entry.file_name().to_string_lossy().starts_with(&prefix) {
            tokio::fs::remove_dir_all(entry.path()).await.map_err(|e| disk(&e))?;
        }
    }
    Ok(())
}

struct Download<'a> {
    ctx: &'a dyn RunContext,
    model: &'a LanguageModel,
    base: &'a str,
    /// Bytes of the files before this one.
    done: u64,
    /// The last whole percent of the download reported.
    shown: Option<u64>,
    to: f64,
}

/// A file being written, and the digest of what it holds.
struct Partial {
    digest: Sha256,
    len: u64,
}

impl Partial {
    async fn of(path: &Path) -> Result<Self, AdapterError> {
        let path = path.to_owned();
        let read = tokio::task::spawn_blocking(move || match crate::digest_of(&path) {
            Ok((digest, len)) => Ok(Self { digest, len }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self { digest: Sha256::new(), len: 0 }),
            Err(e) => Err(e),
        });
        let read = read.await.map_err(|e| AdapterError::parse_error(format!("model digest: {e}")))?;
        read.map_err(|e| disk(&e))
    }
}

impl Download<'_> {
    async fn report(&mut self, len: u64) -> Result<(), AdapterError> {
        let (got, all) = (self.done + len, self.model.bytes().max(1));
        let percent = got * 100 / all;
        if self.shown == Some(percent) {
            return Ok(());
        }
        self.shown = Some(percent);
        #[allow(clippy::cast_precision_loss)] // 0 to 100
        let pct = self.to * percent as f64 / 100.0;
        let what =
            format!("Downloading the {} speech model ({} of {})", self.model.title, size(got), size(all));
        self.ctx.progress(pct, &what).await
    }

    async fn file(&mut self, path: &Path, file: &ModelFile) -> Result<Fetched, AdapterError> {
        let mut have = Partial::of(path).await?;
        let mut failed = 0;
        while have.len < file.bytes {
            let before = have.len;
            match self.go_on(path, file, &mut have).await {
                Ok(Fetched::Cancelled) => return Ok(Fetched::Cancelled),
                Ok(Fetched::Done) => {}
                Err(e) => {
                    failed = if have.len > before { 1 } else { failed + 1 };
                    let passing = matches!(
                        e.class,
                        ErrorClass::SourceUnavailable | ErrorClass::Timeout | ErrorClass::RateLimited
                    );
                    if !passing || failed >= TRIES {
                        return Err(e);
                    }
                    let wait = e.retry_after.unwrap_or(Duration::from_secs(1 << (failed - 1)));
                    tokio::select! {
                        () = tokio::time::sleep(wait.min(STALL)) => {}
                        () = self.ctx.cancelled().wait() => return Ok(Fetched::Cancelled),
                    }
                }
            }
        }
        if have.len != file.bytes || hex::encode(have.digest.finalize()) != file.sha256 {
            tokio::fs::remove_file(path).await.map_err(|e| disk(&e))?;
            return Err(AdapterError::parse_error(format!(
                "{} of the {} speech model isn't the file that was expected, so it was thrown away",
                file.name, self.model.title
            )));
        }
        Ok(Fetched::Done)
    }

    /// One request, for what is missing of the file.
    async fn go_on(
        &mut self,
        path: &Path,
        file: &ModelFile,
        have: &mut Partial,
    ) -> Result<Fetched, AdapterError> {
        const LABEL: &str = "Hugging Face";
        let url = self.model.url(self.base, file);
        check_public_url(&url)?;
        let mut request = self.ctx.http()?.get(&url).timeout(WHOLE);
        if have.len > 0 {
            let range = HeaderValue::from_str(&format!("bytes={}-", have.len))
                .map_err(|_| AdapterError::parse_error("bad header"))?;
            request = request.header(RANGE, range);
        }
        let mut response = tokio::time::timeout(STALL, request.send())
            .await
            .map_err(|_| AdapterError::timeout(format!("{LABEL} doesn't answer")))?
            .map_err(|e| e.into_adapter_error(LABEL))?;
        let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok());
        match response.status() {
            StatusCode::OK => *have = Partial { digest: Sha256::new(), len: 0 },
            StatusCode::PARTIAL_CONTENT => {
                if !header(CONTENT_RANGE).is_some_and(|r| r.starts_with(&format!("bytes {}-", have.len))) {
                    return Err(AdapterError::parse_error(format!("{LABEL} sent another part of the file")));
                }
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = header(RETRY_AFTER).and_then(|v| v.trim().parse().ok()).map(Duration::from_secs);
                return Err(AdapterError::rate_limited(format!("{LABEL}: too many requests"), wait));
            }
            status if status.is_server_error() => {
                return Err(AdapterError::source_unavailable(format!("{LABEL}: HTTP {}", status.as_u16())));
            }
            status => {
                return Err(AdapterError::blocked(format!(
                    "{LABEL} refused the file: HTTP {}",
                    status.as_u16()
                )));
            }
        }
        let mut out = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(have.len == 0)
            .append(have.len > 0)
            .open(path)
            .await
            .map_err(|e| disk(&e))?;
        let end = loop {
            if self.ctx.cancelled().is_set() {
                break Ok(Fetched::Cancelled);
            }
            let chunk = match tokio::time::timeout(STALL, response.chunk()).await {
                Err(_) => break Err(AdapterError::timeout(format!("{LABEL} stopped sending"))),
                Ok(Err(e)) => break Err(HttpError::Request(e).into_adapter_error(LABEL)),
                Ok(Ok(None)) if have.len < file.bytes => {
                    break Err(AdapterError::source_unavailable(format!("{LABEL} ended the file early")));
                }
                Ok(Ok(None)) => break Ok(Fetched::Done),
                Ok(Ok(Some(chunk))) => chunk,
            };
            out.write_all(&chunk).await.map_err(|e| disk(&e))?;
            have.digest.update(&chunk);
            have.len += chunk.len() as u64;
            if have.len > file.bytes {
                break Ok(Fetched::Done); // not the file: the caller's check says so
            }
            self.report(have.len).await?;
        };
        out.flush().await.map_err(|e| disk(&e))?;
        end
    }
}
