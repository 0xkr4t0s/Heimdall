"""Content-addressed blob storage (ADR-0009, 05 §2).

Layout: <root>/sha256/<aa>/<bb>/<sha256>. Writes hash the exact bytes before the atomic rename;
an existing blob with the same hash is kept and the write is skipped (dedup).
Blobs are only ever removed by the operator's tombstone delete (EVD-007).
"""

from __future__ import annotations

import hashlib
import os
import shutil
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import BinaryIO, Protocol

CHUNK = 1024 * 1024


class IntegrityError(Exception):
    """Bytes on disk do not hash to the expected value."""


@dataclass(frozen=True)
class StoredBlob:
    sha256: str
    size: int
    created: bool  # False when the blob already existed (dedup)


class BlobStore(Protocol):
    def put_file(self, path: Path, *, expected_sha256: str | None = None) -> StoredBlob: ...
    def put_bytes(self, data: bytes) -> StoredBlob: ...
    def exists(self, sha256: str) -> bool: ...
    def path(self, sha256: str) -> Path: ...
    def open(self, sha256: str) -> BinaryIO: ...
    def verify(self, sha256: str) -> str | None: ...
    def delete(self, sha256: str) -> None: ...


def hash_file(path: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as fh:
        while chunk := fh.read(CHUNK):
            digest.update(chunk)
            size += len(chunk)
    return digest.hexdigest(), size


def _check_hex(sha256: str) -> str:
    if len(sha256) != 64 or any(c not in "0123456789abcdef" for c in sha256):
        raise ValueError("not a lower-case SHA-256 hex digest")
    return sha256


class FilesystemBlobStore:
    def __init__(self, root: Path) -> None:
        self.root = root
        self._tmp = root / "tmp"
        self._tmp.mkdir(parents=True, exist_ok=True)

    def path(self, sha256: str) -> Path:
        h = _check_hex(sha256)
        return self.root / "sha256" / h[:2] / h[2:4] / h

    def exists(self, sha256: str) -> bool:
        return self.path(sha256).is_file()

    def temp_path(self) -> Path:
        """A scratch file on the same filesystem, so the final rename is atomic."""
        fd, name = tempfile.mkstemp(dir=self._tmp, prefix="put-")
        os.close(fd)
        return Path(name)

    def put_file(self, path: Path, *, expected_sha256: str | None = None) -> StoredBlob:
        """Store a file that is already on this filesystem. The source file is consumed.

        If `expected_sha256` is given (the hash computed while the bytes were received), the
        file is re-hashed after fsync and must match, or nothing is stored.
        """
        with path.open("rb+") as fh:
            os.fsync(fh.fileno())
        sha256, size = hash_file(path)
        if expected_sha256 is not None and sha256 != expected_sha256:
            path.unlink(missing_ok=True)
            raise IntegrityError(f"bytes changed before storage: expected {expected_sha256}, got {sha256}")
        target = self.path(sha256)
        if target.exists():
            path.unlink(missing_ok=True)
            return StoredBlob(sha256, size, created=False)
        target.parent.mkdir(parents=True, exist_ok=True)
        path.chmod(0o444)
        os.replace(path, target)
        _fsync_dir(target.parent)
        return StoredBlob(sha256, size, created=True)

    def put_bytes(self, data: bytes) -> StoredBlob:
        tmp = self.temp_path()
        with tmp.open("wb") as fh:
            fh.write(data)
        return self.put_file(tmp, expected_sha256=hashlib.sha256(data).hexdigest())

    def put_stream(self, stream: BinaryIO) -> StoredBlob:
        tmp = self.temp_path()
        digest = hashlib.sha256()
        with tmp.open("wb") as fh:
            while chunk := stream.read(CHUNK):
                digest.update(chunk)
                fh.write(chunk)
        return self.put_file(tmp, expected_sha256=digest.hexdigest())

    def open(self, sha256: str) -> BinaryIO:
        return self.path(sha256).open("rb")

    def verify(self, sha256: str) -> str | None:
        """Re-hash a blob. Returns the observed hash, or None if the file is missing."""
        p = self.path(sha256)
        if not p.is_file():
            return None
        return hash_file(p)[0]

    def delete(self, sha256: str) -> None:
        p = self.path(sha256)
        if p.exists():
            p.chmod(0o644)
            p.unlink()


def _fsync_dir(directory: Path) -> None:
    fd = os.open(directory, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def link_or_copy_into_temp(store: FilesystemBlobStore, source: Path) -> Path:
    """A temp file with the source's bytes, for `put_file` to consume; the source is left in place.

    A hard link when the source is on the store's filesystem (no copy of a multi-GB video),
    otherwise a streamed copy. Never reads the whole file into memory. A linked source shares the
    stored inode, which `put_file` makes read-only, so callers must not write to it afterwards.
    """
    tmp = store.temp_path()
    tmp.unlink()
    try:
        os.link(source, tmp)
    except OSError:
        shutil.copyfile(source, tmp)
    return tmp
