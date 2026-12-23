//! Content-addressed blob storage (ADR-0009, 05 §2), ported from `heimdall/evidence/blobstore.py`.
//!
//! Layout: `<root>/sha256/<aa>/<bb>/<sha256>`. Writes hash the exact bytes before the atomic rename;
//! an existing blob with the same hash is kept and the write is skipped (dedup). Stored blobs are
//! read-only (`0o444`). Blobs are only ever removed by the operator's tombstone delete (EVD-007).
//!
//! Everything here is blocking file I/O; async callers run it with `spawn_blocking`, as the Python
//! service runs it in a thread.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use heimdall_core::evidence::Sha256Hex;
use sha2::{Digest, Sha256};

/// The size of the pieces files are read and hashed in.
pub const CHUNK: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    /// Bytes on disk do not hash to the expected value.
    #[error("bytes changed before storage: expected {expected}, got {actual}")]
    Integrity { expected: String, actual: String },
    #[error("not a lower-case SHA-256 hex digest")]
    NotADigest,
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// What a write stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlob {
    pub sha256: String,
    pub size: u64,
    /// `false` when the blob already existed (dedup).
    pub created: bool,
}

/// The SHA-256 and size of a file, read in chunks.
pub fn hash_file(path: &Path) -> io::Result<(String, u64)> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hex::encode(digest.finalize()), size))
}

fn check_hex(sha256: &str) -> Result<&str, BlobError> {
    sha256.parse::<Sha256Hex>().map(|_| sha256).map_err(|_| BlobError::NotADigest)
}

/// Blobs under one root directory, with a `tmp/` beside them on the same filesystem.
#[derive(Debug, Clone)]
pub struct FilesystemBlobStore {
    root: PathBuf,
    tmp: PathBuf,
}

impl FilesystemBlobStore {
    /// Opens the store, creating `<root>/tmp` if needed.
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        let tmp = root.join("tmp");
        fs::create_dir_all(&tmp)?;
        Ok(Self { root, tmp })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a blob lives. Refuses anything that isn't a digest, so no path can leave the store.
    pub fn path(&self, sha256: &str) -> Result<PathBuf, BlobError> {
        let h = check_hex(sha256)?;
        Ok(self.root.join("sha256").join(&h[..2]).join(&h[2..4]).join(h))
    }

    pub fn exists(&self, sha256: &str) -> bool {
        self.path(sha256).is_ok_and(|p| p.is_file())
    }

    /// A new empty scratch file on the same filesystem, so the final rename is atomic.
    pub fn temp_path(&self) -> io::Result<PathBuf> {
        let file = tempfile::Builder::new().prefix("put-").tempfile_in(&self.tmp)?;
        let (_, path) = file.keep().map_err(|e| e.error)?;
        Ok(path)
    }

    /// Store a file that is already on this filesystem. The source file is consumed.
    ///
    /// If `expected_sha256` is given (the hash computed while the bytes were received), the file is
    /// hashed again after fsync and must match, or nothing is stored and the file is removed.
    pub fn put_file(&self, path: &Path, expected_sha256: Option<&str>) -> Result<StoredBlob, BlobError> {
        OpenOptions::new().read(true).write(true).open(path)?.sync_all()?;
        let (sha256, size) = hash_file(path)?;
        if let Some(expected) = expected_sha256
            && sha256 != expected
        {
            remove_if_present(path)?;
            return Err(BlobError::Integrity { expected: expected.to_owned(), actual: sha256 });
        }
        let target = self.path(&sha256)?;
        if target.exists() {
            remove_if_present(path)?;
            return Ok(StoredBlob { sha256, size, created: false });
        }
        let parent = target.parent().map(Path::to_path_buf).unwrap_or_else(|| self.root.clone());
        fs::create_dir_all(&parent)?;
        fs::set_permissions(path, Permissions::from_mode(0o444))?;
        fs::rename(path, &target)?;
        File::open(&parent)?.sync_all()?;
        Ok(StoredBlob { sha256, size, created: true })
    }

    pub fn put_bytes(&self, data: &[u8]) -> Result<StoredBlob, BlobError> {
        let tmp = self.temp_path()?;
        File::create(&tmp)?.write_all(data)?;
        let expected = hex::encode(Sha256::digest(data));
        self.put_file(&tmp, Some(&expected))
    }

    /// Store what a reader yields, hashed as it is written.
    pub fn put_stream(&self, stream: &mut impl Read) -> Result<StoredBlob, BlobError> {
        let tmp = self.temp_path()?;
        let mut digest = Sha256::new();
        {
            let mut out = File::create(&tmp)?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                let n = stream.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
                out.write_all(&buf[..n])?;
            }
        }
        let expected = hex::encode(digest.finalize());
        self.put_file(&tmp, Some(&expected))
    }

    pub fn open(&self, sha256: &str) -> Result<File, BlobError> {
        Ok(File::open(self.path(sha256)?)?)
    }

    /// Hash a blob again. The observed hash, or `None` if the file is missing.
    pub fn verify(&self, sha256: &str) -> Result<Option<String>, BlobError> {
        let p = self.path(sha256)?;
        if !p.is_file() {
            return Ok(None);
        }
        Ok(Some(hash_file(&p)?.0))
    }

    /// Where the small picture of a blob is kept ([`crate::thumbnail`]): beside the evidence, not in
    /// it. It can be made again and is left out of backups, like everything under `cache/`.
    pub fn thumbnail_path(&self, sha256: &str) -> Result<PathBuf, BlobError> {
        let h = check_hex(sha256)?;
        Ok(self.root.join("cache").join("thumbnails").join(&h[..2]).join(h))
    }

    /// Keep the small picture of a blob. One whose blob was deleted meanwhile doesn't stay: the
    /// delete takes the blob first and then the picture, so one of the two sees the other.
    pub fn put_thumbnail(&self, sha256: &str, data: &[u8]) -> Result<(), BlobError> {
        let target = self.thumbnail_path(sha256)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = tempfile::Builder::new().prefix("thumb-").tempfile_in(&self.tmp)?;
        file.write_all(data)?;
        file.persist(&target).map_err(|e| e.error)?;
        if !self.exists(sha256) {
            remove_if_present(&target)?;
        }
        Ok(())
    }

    /// Remove a blob and its small picture (the tombstone delete's last step only).
    pub fn delete(&self, sha256: &str) -> Result<(), BlobError> {
        let p = self.path(sha256)?;
        if p.exists() {
            fs::set_permissions(&p, Permissions::from_mode(0o644))?;
            fs::remove_file(&p)?;
        }
        remove_if_present(&self.thumbnail_path(sha256)?)?;
        Ok(())
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A scratch file with the source's bytes, for `put_file` to consume; the source is left in place.
///
/// A hard link when the source is on the store's filesystem (no copy of a multi-GB video), otherwise
/// a copy. A linked source shares the stored inode, which `put_file` makes read-only, so callers
/// must not write to it afterwards.
pub fn link_or_copy_into_temp(store: &FilesystemBlobStore, source: &Path) -> io::Result<PathBuf> {
    let tmp = store.temp_path()?;
    fs::remove_file(&tmp)?;
    if fs::hard_link(source, &tmp).is_err() {
        fs::copy(source, &tmp)?;
    }
    Ok(tmp)
}
