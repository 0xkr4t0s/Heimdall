//! The export job (ADR-0036).
//!
//! It implements the adapter contract so that the worker runs, reports and cancels it like any run,
//! but it is a part of the platform: it holds the database, which an adapter never does, and the
//! adapter catalogue doesn't list it. The worker adds it to its registry; the API keeps it out of
//! `POST /cases/{case_id}/jobs` and starts it from its own route.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use heimdall_adapter_sdk::context::{CaptureData, CaptureOptions};
use heimdall_adapter_sdk::{Adapter, AdapterError, AdapterMeta, RunContext, RunSummary, emit_result};
use heimdall_core::Settings;
use heimdall_core::evidence::Sha256Hex;
use heimdall_evidence::FilesystemBlobStore;
use heimdall_evidence::service::get_item;
use heimdall_evidence::timestamp::{self, Authority};
use heimdall_imaging::vision::{ImageLimits, prepare_image};
use heimdall_store::Database;
use heimdall_store::audit::{self, Entry};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::dossier::{Now, map};
use crate::gather::{Contents, GatherError, Item, gather};
use crate::html::{Heading, Picture, Pictures, render};
use crate::input::ExportInput;
use crate::narrative::Told;
use crate::package::{Package, PackageError, Sum, audit_lines, manifest};

/// The run's adapter name, and what marks a file as an export's.
pub const ADAPTER: &str = "case_export";
/// What names the software in the report, the manifest and the evidence's `transform`.
pub const GENERATOR: &str = concat!("Heimdall ", env!("CARGO_PKG_VERSION"));
const TOOL: &str = "heimdall-report";

/// Long edges, in pixels.
const LARGE_EDGE: u32 = 1600;
const SMALL_EDGE: u32 = 320;
/// More previews than this make a page no browser likes. The items are listed all the same.
const MAX_PREVIEWS: usize = 500;
/// Large pictures of a dossier; the evidence list still has a preview of the others.
const MAX_LARGE: usize = 150;
/// A picture file larger than this gets no preview.
const MAX_PICTURE: i64 = 200 * 1024 * 1024;

static META: LazyLock<AdapterMeta> = LazyLock::new(|| {
    #[allow(clippy::expect_used)] // a constant manifest; the tests read it
    AdapterMeta::from_toml(include_str!("../adapter.toml")).expect("case_export's adapter.toml is valid")
});

/// The export run.
#[derive(Clone)]
pub struct ExportCase {
    db: Database,
    store: FilesystemBlobStore,
    settings: Arc<Settings>,
}

/// What became of the trusted time stamp over the ZIP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Stamp {
    /// No authority is configured.
    Off,
    Stamped {
        /// The token's evidence item.
        sha256: String,
        at: Option<String>,
    },
    Failed {
        detail: String,
    },
}

/// The run's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseExport {
    pub title: String,
    pub report_sha256: String,
    pub report_size: u64,
    pub zip_sha256: String,
    pub zip_size: u64,
    pub manifest_sha256: String,
    pub entities: usize,
    pub evidence: usize,
    pub notes: usize,
    pub locations: usize,
    /// Evidence the report mentions and the ZIP doesn't hold.
    pub left_out: usize,
    pub timestamp: Stamp,
    /// The dossier it is of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dossier_id: Option<String>,
}

impl From<GatherError> for AdapterError {
    fn from(e: GatherError) -> Self {
        match e {
            GatherError::NoCase | GatherError::Refused { .. } => Self::invalid_input(e.to_string()),
            GatherError::Evidence(_) => Self::parse_error(e.to_string()),
            GatherError::Database(_) | GatherError::Graph(_) | GatherError::Audit(_) => {
                tracing::error!(module = "report", error = %e, "report.read_failed");
                Self::source_unavailable("the case can't be read from the database")
            }
        }
    }
}

impl From<PackageError> for AdapterError {
    fn from(e: PackageError) -> Self {
        Self::parse_error(e.to_string())
    }
}

fn database(e: impl std::fmt::Display) -> AdapterError {
    tracing::error!(module = "report", error = %e, "report.database_failed");
    AdapterError::source_unavailable("the database can't be reached")
}

/// Runs file work off the async threads.
async fn blocking<T, E>(work: impl FnOnce() -> Result<T, E> + Send + 'static) -> Result<T, AdapterError>
where
    T: Send + 'static,
    E: Into<AdapterError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| AdapterError::parse_error(e.to_string()))?
        .map_err(Into::into)
}

/// The selection, read in one snapshot that writes nothing.
pub(crate) async fn read(
    db: &Database,
    store: &FilesystemBlobStore,
    case_id: &str,
    input: &ExportInput,
) -> Result<Contents, AdapterError> {
    let mut tx = db.begin().await.map_err(database)?;
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(database)?;
    let contents = gather(&mut tx, store, case_id, input).await?;
    tx.commit().await.map_err(database)?;
    Ok(contents)
}

impl ExportCase {
    pub fn new(db: Database, store: FilesystemBlobStore, settings: Arc<Settings>) -> Self {
        Self { db, store, settings }
    }

    /// Stamps the bundles' manifests that never were, so that their tokens go along. The first
    /// failure ends it: the export doesn't depend on the authority.
    async fn stamp_bundles(
        &self,
        ctx: &dyn RunContext,
        authority: &Authority,
        manifests: &[String],
    ) -> Result<usize, AdapterError> {
        for (done, sha256) in manifests.iter().enumerate() {
            if ctx.cancelled().is_set() {
                return Ok(done);
            }
            ctx.progress(5.0, &format!("Time stamping bundle {} of {}", done + 1, manifests.len())).await?;
            if let Err(detail) = self.stamp(authority, sha256, ctx.case_id()).await {
                ctx.log().warning("report.bundle_not_stamped", &[("error", json!(detail))]);
                return Ok(done);
            }
            // The authority's pause between queries (05 §6); the ZIP's own query follows.
            tokio::time::sleep(self.pause()).await;
        }
        Ok(manifests.len())
    }

    fn pause(&self) -> Duration {
        Duration::from_secs(u64::from(self.settings.timestamp.interval_s))
    }

    /// The token's hash.
    async fn stamp(&self, authority: &Authority, sha256: &str, case_id: &str) -> Result<String, String> {
        let hash: Sha256Hex = sha256.parse().map_err(|_| format!("{sha256} is not a SHA-256"))?;
        timestamp::stamp_item(&self.db, &self.store, authority, &hash, case_id)
            .await
            .map(|token| token.sha256.to_string())
            .map_err(|e| e.to_string())
    }

    async fn stamp_zip(
        &self,
        authority: Option<Result<Authority, String>>,
        sha256: &str,
        case_id: &str,
    ) -> Stamp {
        let token = match authority {
            None => return Stamp::Off,
            Some(Err(detail)) => return Stamp::Failed { detail },
            Some(Ok(authority)) => match self.stamp(&authority, sha256, case_id).await {
                Ok(token) => token,
                Err(detail) => return Stamp::Failed { detail },
            },
        };
        let item = match self.db.acquire().await {
            Ok(mut conn) => get_item(&mut conn, &token, case_id).await.ok().flatten(),
            Err(_) => None,
        };
        let at = item
            .and_then(|i| i.transform)
            .and_then(|t| t.get("timestamp").and_then(Value::as_str).map(str::to_owned));
        Stamp::Stamped { sha256: token, at }
    }

    /// Makes one preview. A picture that can't be read has none; the file still goes along.
    async fn picture(&self, item: &Item, edge: u32) -> Option<Picture> {
        if !item.mime.starts_with("image/") || item.size > MAX_PICTURE {
            return None;
        }
        let path = self.store.path(&item.sha256).ok()?;
        tokio::task::spawn_blocking(move || {
            let raw = std::fs::read(path).ok()?;
            let part = prepare_image(&raw, "preview", ImageLimits::edge(edge)).ok()?;
            Some(Picture {
                media_type: part.media_type().as_str(),
                base64: STANDARD.encode(part.data()),
                width: part.width(),
                height: part.height(),
            })
        })
        .await
        .ok()
        .flatten()
    }

    async fn pictures(&self, ctx: &dyn RunContext, contents: &Contents) -> Result<Pictures, AdapterError> {
        let mut out = Pictures::default();
        for bundle in contents.locations.iter().filter_map(|l| l.bundles.first()) {
            let part = |role: &str| bundle.parts.iter().find(|(r, _)| r == role).map(|(_, sha256)| sha256);
            let wanted = match part("side_by_side") {
                Some(both) => vec![both],
                None => part("subject_crop")
                    .or(bundle.subject_sha256.as_ref())
                    .into_iter()
                    .chain(part("reference"))
                    .collect(),
            };
            for item in wanted.into_iter().filter_map(|sha256| contents.item(sha256)) {
                if let Some(picture) = self.picture(item, LARGE_EDGE).await {
                    out.large.insert(item.sha256.clone(), picture);
                }
            }
        }
        for block in contents.dossier.iter().flat_map(|d| &d.blocks) {
            match &block.now {
                Now::Evidence(shown) if !out.large.contains_key(&shown.item.sha256) => {
                    if out.large.len() < MAX_LARGE
                        && let Some(picture) = self.picture(&shown.item, LARGE_EDGE).await
                    {
                        out.large.insert(shown.item.sha256.clone(), picture);
                    }
                }
                Now::Map(shown) => {
                    let shown = shown.clone();
                    let drawn = blocking(move || {
                        map::draw(&shown).map_err(|e| AdapterError::parse_error(e.to_string()))
                    });
                    if let Some(svg) = drawn.await? {
                        out.maps.insert(block.id.clone(), svg);
                    }
                }
                _ => {}
            }
        }
        let images = contents.evidence.iter().filter(|i| i.mime.starts_with("image/"));
        for (done, item) in images.take(MAX_PREVIEWS).enumerate() {
            if ctx.cancelled().is_set() {
                break;
            }
            if done % 20 == 0 {
                ctx.progress(15.0, "Making previews").await?;
            }
            if let Some(picture) = self.picture(item, SMALL_EDGE).await {
                out.small.insert(item.sha256.clone(), picture);
            }
        }
        Ok(out)
    }

    /// Writes the ZIP. Every file is hashed again on the way in; one that isn't what was captured
    /// ends the run before anything is kept.
    async fn pack(
        &self,
        ctx: &dyn RunContext,
        path: PathBuf,
        heading: Heading<'_>,
        input: &ExportInput,
        contents: &Contents,
        report: &str,
    ) -> Result<Sum, AdapterError> {
        let html = report.as_bytes().to_vec();
        let (mut package, report) = blocking(move || {
            let mut package = Package::create(&path)?;
            let sum = package.add("report.html", &html)?;
            Ok::<_, PackageError>((package, sum))
        })
        .await?;
        let total: i64 = contents.files().map(|i| i.size).sum();
        let mut copied = 0;
        let mut told = 0.0;
        for item in contents.files() {
            if ctx.cancelled().is_set() {
                return Err(AdapterError::invalid_input("cancelled"));
            }
            let path = self
                .store
                .path(&item.sha256)
                .map_err(|e| AdapterError::parse_error(format!("evidence {}: {e}", item.sha256)))?;
            let added = item.clone();
            package = blocking(move || {
                package.add_evidence(&added, &path)?;
                Ok::<_, PackageError>(package)
            })
            .await?;
            copied += item.size;
            #[allow(clippy::cast_precision_loss)] // a percentage
            let pct = 25.0 + 60.0 * copied as f64 / total.max(1) as f64;
            if pct - told >= 2.0 {
                told = pct;
                ctx.progress(pct, "Copying evidence").await?;
            }
        }
        let manifest = manifest(heading, input, contents, &report);
        let manifest =
            serde_json::to_vec_pretty(&manifest).map_err(|e| AdapterError::parse_error(e.to_string()))?;
        let (graph, audit) = (contents.graph.jsonl.clone(), audit_lines(&contents.audit.rows));
        blocking(move || {
            package.add("graph.ftm.jsonl", &graph)?;
            package.add("audit.jsonl", &audit)?;
            package.add("manifest.json", &manifest)?;
            package.finish()
        })
        .await
    }

    async fn record(
        &self,
        case_id: &str,
        input: &ExportInput,
        narrative: Option<&Told>,
        result: &CaseExport,
    ) -> Result<(), AdapterError> {
        let mut tx = self.db.begin().await.map_err(database)?;
        let mut entry = Entry::new(format!("adapter:{ADAPTER}"), "case.export")
            .case(case_id)
            .subject("evidence", &result.zip_sha256)
            .detail("title", result.title.as_str())
            .detail("report_sha256", result.report_sha256.as_str())
            .detail("manifest_sha256", result.manifest_sha256.as_str())
            .detail("whole_case", input.is_whole_case())
            .detail("entities", result.entities)
            .detail("evidence", result.evidence)
            .detail("notes", result.notes)
            .detail("locations", result.locations);
        if let Some(dossier) = &input.dossier {
            entry = entry.detail("dossier_id", dossier.id.as_str()).detail("revision", dossier.revision);
        }
        if let Some(told) = narrative {
            entry = entry
                .detail("narrative_run_id", told.run_id.as_str())
                .detail("narrative_model", told.model.as_deref())
                .detail("narrative_edited", told.edited);
        }
        audit::append(&mut tx, entry).await.map_err(database)?;
        tx.commit().await.map_err(database)
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// A title as a file name: letters, digits and dashes.
fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars().take(80) {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "case".to_owned() } else { out.to_owned() }
}

#[async_trait]
impl Adapter for ExportCase {
    type Input = ExportInput;

    fn meta(&self) -> &AdapterMeta {
        &META
    }

    async fn run(&self, ctx: &dyn RunContext, input: ExportInput) -> Result<RunSummary, AdapterError> {
        let case_id = ctx.case_id().to_owned();
        ctx.progress(1.0, "Reading the case").await?;
        let mut contents = read(&self.db, &self.store, &case_id, &input).await?;
        let authority = match Authority::from_settings(&self.settings) {
            Ok(authority) => authority.map(Ok),
            Err(e) => Some(Err(e.message)),
        };
        if let Some(Ok(authority)) = &authority
            && !contents.unstamped.is_empty()
            && self.stamp_bundles(ctx, authority, &contents.unstamped).await? > 0
        {
            // The tokens are evidence of the case like the rest.
            contents = read(&self.db, &self.store, &case_id, &input).await?;
        }
        if contents.dossier.is_none()
            && contents.entities.is_empty()
            && contents.evidence.is_empty()
            && contents.notes.is_empty()
        {
            return Err(AdapterError::invalid_input("the selection holds nothing to export"));
        }

        let title = if input.title.is_empty() { contents.case_title.clone() } else { input.title.clone() };
        let heading = Heading { title: &title, opening: &input.opening, generator: GENERATOR };
        ctx.progress(10.0, "Making previews").await?;
        let pictures = self.pictures(ctx, &contents).await?;
        let report = render(heading, &contents, &pictures);
        drop(pictures);
        ctx.progress(25.0, "Copying evidence").await?;
        let path = ctx.scratch_dir()?.join("export.zip");
        let manifest = self.pack(ctx, path.clone(), heading, &input, &contents, &report).await?;

        ctx.progress(88.0, "Saving the export as evidence").await?;
        let name = format!("{}-{}", slug(&title), contents.taken_at.date());
        let transform = |op: &str| {
            object(json!({
                "tool": TOOL,
                "version": env!("CARGO_PKG_VERSION"),
                "op": op,
                "manifest_sha256": manifest.sha256,
            }))
        };
        let report = ctx
            .capture(
                CaptureData::Bytes(report.into_bytes()),
                CaptureOptions {
                    mime: Some("text/html".to_owned()),
                    origin: Some("api".to_owned()),
                    original_name: Some(format!("{name}.html")),
                    transform: Some(transform("case_report")),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        let zip = ctx
            .capture(
                CaptureData::Path(path),
                CaptureOptions {
                    mime: Some("application/zip".to_owned()),
                    derived_from: Some(report.sha256.to_string()),
                    original_name: Some(format!("{name}.zip")),
                    transform: Some(transform("case_export")),
                    ..CaptureOptions::default()
                },
            )
            .await?;
        ctx.progress(95.0, "Time stamping the export").await?;
        let zip_sha256 = zip.sha256.to_string();
        let timestamp = self.stamp_zip(authority, &zip_sha256, &case_id).await;
        let result = CaseExport {
            title,
            report_sha256: report.sha256.to_string(),
            report_size: report.size,
            zip_sha256,
            zip_size: zip.size,
            manifest_sha256: manifest.sha256,
            entities: contents.dossier.as_ref().map_or(contents.entities.len(), |d| d.entities),
            evidence: contents.evidence.len(),
            notes: contents.notes.len(),
            locations: contents.locations.len(),
            left_out: contents.left_out.len(),
            timestamp,
            dossier_id: contents.dossier.as_ref().map(|d| d.id.clone()),
        };
        self.record(&case_id, &input, contents.narrative.as_ref(), &result).await?;
        emit_result(ctx, &result).await?;
        let message = match &result.timestamp {
            Stamp::Failed { detail } => format!("Export ready, without a trusted time stamp: {detail}"),
            _ => "Export ready".to_owned(),
        };
        ctx.progress(100.0, &message).await?;
        Ok(RunSummary { message, results: 1, evidence: 2, tool_version: Some(GENERATOR.to_owned()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_reads_and_the_run_is_the_default_workers() {
        assert_eq!(META.name, ADAPTER);
        assert_eq!(META.queue_name(), "default");
        assert_eq!(META.retry.max_attempts, 1);
    }

    #[test]
    fn a_title_becomes_a_file_name() {
        assert_eq!(slug("Harbour fire: 2026/12 \"draft\""), "harbour-fire-2026-12-draft");
        assert_eq!(slug("../.."), "case");
        assert_eq!(slug("Zürich"), "zürich");
    }
}
