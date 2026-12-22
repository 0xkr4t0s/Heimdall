//! The ZIP (docs/05 §7): the report, the files as they were captured, and what is needed to check
//! them without Heimdall.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use heimdall_core::timeutil::py_isoformat;
use heimdall_evidence::blobstore::CHUNK;
use heimdall_store::audit::AuditRow;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::dossier::freeze;
use crate::gather::{Contents, Item};
use crate::html::Heading;
use crate::input::{EvidencePick, ExportInput, Pick};

pub const MANIFEST_TYPE: &str = "case_export";
/// Goes up when `scripts/verify_export.py` has to read the ZIP differently.
pub const MANIFEST_VERSION: i64 = 1;

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("the file of evidence {0} is missing; restore it from a backup, or leave the item out")]
    Missing(String),
    #[error("the file of evidence {sha256} no longer has the hash it was captured with (it is {actual} now)")]
    Changed { sha256: String, actual: String },
    #[error("the ZIP can't be written: {0}")]
    Write(#[from] io::Error),
    #[error("the ZIP can't be written: {0}")]
    Zip(#[from] zip::result::ZipError),
}

/// What an operating system opens the file with. A type that isn't listed gets `bin`: the name must
/// never promise more than the sniffed type says.
fn extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/tiff" => "tif",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/heic" | "image/heif" => "heic",
        "image/avif" => "avif",
        "image/svg+xml" => "svg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "video/x-msvideo" => "avi",
        "video/mpeg" => "mpg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "application/pdf" => "pdf",
        "application/json" | "application/x-ndjson" => "json",
        "application/warc" => "warc",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/zip" => "zip",
        "text/html" => "html",
        "text/xml" | "application/xml" => "xml",
        "text/csv" => "csv",
        "text/vtt" => "vtt",
        mime if mime.starts_with("text/") => "txt",
        _ => "bin",
    }
}

/// Where an item lies in the ZIP.
pub fn file_name(item: &Item) -> String {
    let extension = if item.is_token() { "tsr" } else { extension(&item.mime) };
    format!("evidence/{}.{extension}", item.sha256)
}

/// A file as the ZIP holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sum {
    pub sha256: String,
    pub size: u64,
}

/// A ZIP being written. Files are stored, not compressed: most evidence is compressed already, and
/// a stored file can be taken out of a damaged ZIP.
pub struct Package {
    zip: ZipWriter<File>,
    sums: BTreeMap<String, Sum>,
}

impl Package {
    pub fn create(path: &Path) -> Result<Self, PackageError> {
        Ok(Self { zip: ZipWriter::new(File::create_new(path)?), sums: BTreeMap::new() })
    }

    /// Copies from `from`, hashing what is written.
    fn copy(&mut self, name: &str, mut from: impl Read) -> Result<Sum, PackageError> {
        // The date a file has in the ZIP would be the date it was packed, which says nothing.
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o644)
            .large_file(true);
        self.zip.start_file(name, options)?;
        let mut digest = Sha256::new();
        let mut size = 0;
        let mut buf = vec![0; CHUNK];
        loop {
            let read = from.read(&mut buf)?;
            if read == 0 {
                break;
            }
            digest.update(&buf[..read]);
            self.zip.write_all(&buf[..read])?;
            size += read as u64;
        }
        let sum = Sum { sha256: hex::encode(digest.finalize()), size };
        self.sums.insert(name.to_owned(), sum.clone());
        Ok(sum)
    }

    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<Sum, PackageError> {
        self.copy(name, data)
    }

    /// Adds an evidence file, which must still be the one that was captured.
    pub fn add_evidence(&mut self, item: &Item, blob: &Path) -> Result<(), PackageError> {
        let file = File::open(blob).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => PackageError::Missing(item.sha256.clone()),
            _ => PackageError::Write(e),
        })?;
        let sum = self.copy(&file_name(item), file)?;
        if sum.sha256 != item.sha256 {
            return Err(PackageError::Changed { sha256: item.sha256.clone(), actual: sum.sha256 });
        }
        Ok(())
    }

    /// Writes `manifest.sha256` over everything before it and closes the ZIP. Returns the hash of
    /// that list, which stands for the whole export.
    pub fn finish(mut self) -> Result<Sum, PackageError> {
        let list: String = self.sums.iter().map(|(name, sum)| format!("{}  {name}\n", sum.sha256)).collect();
        let sum = self.copy("manifest.sha256", list.as_bytes())?;
        self.zip.finish()?.sync_all()?;
        Ok(sum)
    }
}

/// `audit.jsonl`: each row as it was hashed, with its id and hash.
pub fn audit_lines(rows: &[AuditRow]) -> Vec<u8> {
    let mut out = String::new();
    for row in rows {
        // `row` is already canonical JSON: put in as it is, the bytes stay the ones that were hashed.
        out.push_str(&format!(
            "{{\"id\":{},\"row_hash\":\"{}\",\"row\":{}}}\n",
            row.id,
            row.row_hash,
            row.canonical_row()
        ));
    }
    out.into_bytes()
}

fn selection(input: &ExportInput) -> Value {
    if let Some(dossier) = &input.dossier {
        let evidence = if dossier.cited { "cited" } else { "shown" };
        return json!({"entities": "shown", "evidence": evidence, "notes": "none"});
    }
    let pick = |pick: &Pick| match pick {
        Pick::All => "all",
        Pick::Some(ids) if ids.is_empty() => "none",
        Pick::Some(_) => "chosen",
    };
    json!({
        "entities": pick(&input.entities),
        "evidence": match &input.evidence {
            EvidencePick::All => "all",
            EvidencePick::Cited => "cited",
            EvidencePick::Some(ids) if ids.is_empty() => "none",
            EvidencePick::Some(_) => "chosen",
        },
        "notes": pick(&input.notes),
    })
}

/// `manifest.json`.
pub fn manifest(heading: Heading<'_>, input: &ExportInput, contents: &Contents, report: &Sum) -> Value {
    let evidence: Vec<Value> = contents
        .files()
        .map(|item| {
            json!({
                "file": file_name(item),
                "sha256": item.sha256,
                "size": item.size,
                "mime": item.mime,
                "name": item.original_name,
                "captured_at": py_isoformat(item.captured_at),
                "origin": item.origin,
                "source_url": item.source_url,
                "adapter": item.adapter,
                "adapter_version": item.adapter_version,
                "run_id": item.run_id,
                "derived_from": item.derived_from_sha256,
                "transform": item.transform,
                "archive_urls": item.archive_urls,
            })
        })
        .collect();
    let bundles: Vec<Value> = contents
        .locations
        .iter()
        .flat_map(|location| location.bundles.iter().map(move |bundle| (location, bundle)))
        .map(|(location, bundle)| {
            json!({
                "entity_id": location.entity_id,
                "manifest": bundle.manifest_sha256,
                "subject": bundle.subject_sha256,
                "parts": bundle
                    .parts
                    .iter()
                    .map(|(role, sha256)| json!({"role": role, "sha256": sha256}))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let audit = &contents.audit;
    let mut out = json!({
        "type": MANIFEST_TYPE,
        "version": MANIFEST_VERSION,
        "generator": heading.generator,
        "created_at": py_isoformat(contents.taken_at),
        "title": heading.title,
        "case": {"id": contents.case_id, "title": contents.case_title},
        "selection": selection(input),
        // Null when it has none. What it cites is in the report.
        "narrative": contents.narrative.as_ref().map(|told| {
            json!({
                "drafted_by": {"provider": told.provider, "model": told.model, "prompt": told.prompt},
                "run_id": told.run_id,
                "edited": told.edited,
            })
        }),
        "report": {"file": "report.html", "sha256": report.sha256, "size": report.size},
        "evidence": evidence,
        "bundles": bundles,
        "graph": {"file": "graph.ftm.jsonl", "entities": contents.graph.entities},
        "audit": {
            "file": "audit.jsonl",
            "rows": audit.rows.len(),
            "withheld": audit.withheld,
            "chain": {
                "ok": audit.chain.ok,
                "checked": audit.chain.checked,
                "broken_at_id": audit.chain.broken_at_id,
            },
            "head": audit.head.as_ref().map(|(id, hash)| json!({"id": id, "row_hash": hash})),
        },
        "left_out": contents
            .left_out
            .iter()
            .map(|item| json!({"sha256": item.sha256, "why": item.why}))
            .collect::<Vec<_>>(),
    });
    if let Some(dossier) = &contents.dossier {
        out["dossier"] = freeze::manifest(dossier);
    }
    out
}
