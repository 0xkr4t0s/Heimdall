from __future__ import annotations

import hashlib
from pathlib import Path

import pytest
from sqlalchemy import func, select

from heimdall.audit.models import AuditLog
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore, IntegrityError
from heimdall.evidence.models import EvidenceItem, IntegrityCheck
from heimdall.evidence.service import (
    EvidenceNotFound,
    Provenance,
    capture_bytes,
    capture_file,
    record_archive,
    tombstone_delete,
    verify_all,
)
from tests.integration.helpers import PNG, make_case

UPLOAD = Provenance(origin="upload", actor="operator", original_name="photo.txt")


@pytest.fixture
def store(settings: Settings) -> FilesystemBlobStore:
    return FilesystemBlobStore(settings.evidence_dir)


async def test_evd001_same_bytes_one_blob_one_row_per_case(db: Database, store: FilesystemBlobStore) -> None:
    case_a, case_b = await make_case(db), await make_case(db)
    async with db.session() as s, s.begin():
        ref_a = await capture_bytes(s, store, case_id=case_a, data=PNG, provenance=UPLOAD)
        again = await capture_bytes(s, store, case_id=case_a, data=PNG, provenance=UPLOAD)
        ref_b = await capture_bytes(s, store, case_id=case_b, data=PNG, provenance=UPLOAD)
    assert ref_a.sha256 == again.sha256 == ref_b.sha256 == hashlib.sha256(PNG).hexdigest()
    blobs = list((store.root / "sha256").rglob("*"))
    assert [p for p in blobs if p.is_file()] == [store.path(ref_a.sha256)]
    async with db.session() as s:
        rows = await s.scalar(
            select(func.count()).select_from(EvidenceItem).where(EvidenceItem.sha256 == ref_a.sha256)
        )
    assert rows == 2


async def test_evd002_records_context_and_sniffs_mime(db: Database, store: FilesystemBlobStore) -> None:
    case_id = await make_case(db)
    async with db.session() as s, s.begin():
        ref = await capture_bytes(s, store, case_id=case_id, data=PNG, provenance=UPLOAD)
    async with db.session() as s:
        item = await s.get(EvidenceItem, (ref.sha256, case_id))
        audit = await s.scalar(
            select(AuditLog).where(AuditLog.subject_id == ref.sha256, AuditLog.case_id == case_id)
        )
    assert item is not None and audit is not None
    assert item.mime == "image/png"  # from the bytes, not the .txt name
    assert item.size == len(PNG) and item.origin == "upload" and item.captured_at.tzinfo is not None
    assert audit.action == "evidence.capture" and audit.case_id == case_id


async def test_evd001_hash_mismatch_before_rename_stores_nothing(
    db: Database, store: FilesystemBlobStore
) -> None:
    case_id = await make_case(db)
    tmp = store.temp_path()
    tmp.write_bytes(PNG)
    with pytest.raises(IntegrityError):
        async with db.session() as s, s.begin():
            await capture_file(
                s, store, case_id=case_id, path=tmp, provenance=UPLOAD, expected_sha256="0" * 64
            )
    assert (
        not any(p.is_file() for p in (store.root / "sha256").rglob("*"))
        if (store.root / "sha256").exists()
        else True
    )
    async with db.session() as s:
        assert await s.scalar(select(func.count()).select_from(EvidenceItem)) == 0


async def test_evd005_missing_or_changed_blob_fails_integrity(
    db: Database, store: FilesystemBlobStore
) -> None:
    case_id = await make_case(db)
    async with db.session() as s, s.begin():
        good = await capture_bytes(s, store, case_id=case_id, data=b"good bytes", provenance=UPLOAD)
        gone = await capture_bytes(s, store, case_id=case_id, data=b"will vanish", provenance=UPLOAD)
        changed = await capture_bytes(s, store, case_id=case_id, data=b"will change", provenance=UPLOAD)
    store.path(gone.sha256).unlink()
    p = store.path(changed.sha256)
    p.chmod(0o644)
    p.write_bytes(b"tampered")
    async with db.session() as s, s.begin():
        outcomes = {o.sha256: o for o in await verify_all(s, store)}
    assert outcomes[good.sha256].ok
    assert outcomes[gone.sha256].detail == "blob file is missing"
    assert outcomes[changed.sha256].detail == "content hash does not match"
    async with db.session() as s:
        failed = await s.scalar(
            select(func.count()).select_from(IntegrityCheck).where(IntegrityCheck.ok.is_(False))
        )
    assert failed == 2


async def test_evd007_tombstone_keeps_hash_and_shared_blob(db: Database, store: FilesystemBlobStore) -> None:
    case_a, case_b = await make_case(db), await make_case(db)
    async with db.session() as s, s.begin():
        ref = await capture_bytes(s, store, case_id=case_a, data=PNG, provenance=UPLOAD)
        await capture_bytes(s, store, case_id=case_b, data=PNG, provenance=UPLOAD)
    async with db.session() as s, s.begin():
        removed = await tombstone_delete(
            s, store, sha256=ref.sha256, case_id=case_a, reason="duplicate upload"
        )
    assert removed is False and store.exists(ref.sha256)  # case B still uses it
    async with db.session() as s, s.begin():
        removed = await tombstone_delete(s, store, sha256=ref.sha256, case_id=case_b, reason="not relevant")
    assert removed is True and not store.exists(ref.sha256)
    async with db.session() as s:
        item = await s.get(EvidenceItem, (ref.sha256, case_a))
    assert item is not None and item.deleted_at is not None and item.tombstone_reason == "duplicate upload"
    with pytest.raises(EvidenceNotFound):
        async with db.session() as s, s.begin():
            await tombstone_delete(s, store, sha256=ref.sha256, case_id=case_a, reason="again")


def test_evd008_derived_evidence_requires_parent_and_transform() -> None:
    with pytest.raises(ValueError, match="EVD-008"):
        Provenance(origin="derived", actor="system", derived_from_sha256="a" * 64)


def test_blob_paths_reject_non_hashes(tmp_path: Path) -> None:
    store = FilesystemBlobStore(tmp_path)
    with pytest.raises(ValueError, match="SHA-256"):
        store.path("../../etc/passwd")


async def test_images_get_a_phash_at_capture_stored_as_bit64(
    db: Database, store: FilesystemBlobStore
) -> None:
    """03 §4: evidence.item.phash for every image, so near-duplicates (MV-014) and fusion
    (MV-004) can compare in the database with bit_count(a # b)."""
    from io import BytesIO

    from PIL import Image
    from sqlalchemy import text

    from heimdall.core.imaging import distance, phash

    def jpeg(color: tuple[int, int, int], quality: int) -> bytes:
        img = Image.new("RGB", (64, 64), color)
        for x in range(32):
            img.putpixel((x, x), (255, 255, 255))
        buf = BytesIO()
        img.save(buf, "JPEG", quality=quality)
        return buf.getvalue()

    case_id = await make_case(db)
    first, second = jpeg((10, 120, 200), 95), jpeg((10, 120, 200), 40)
    scratch = store.root / "tmp" / "upload.jpg"
    scratch.parent.mkdir(parents=True, exist_ok=True)
    scratch.write_bytes(second)
    async with db.session() as s, s.begin():
        a = await capture_bytes(s, store, case_id=case_id, data=first, provenance=UPLOAD)
        b = await capture_file(s, store, case_id=case_id, path=scratch, provenance=UPLOAD)
        text_ref = await capture_bytes(s, store, case_id=case_id, data=b"plain text", provenance=UPLOAD)
    assert a.phash == phash(first) and b.phash == phash(second) and text_ref.phash is None
    async with db.session() as s:
        stored = await s.get(EvidenceItem, (a.sha256, case_id))
        in_db = await s.scalar(
            text("SELECT bit_count(x.phash # y.phash) FROM evidence.item x, evidence.item y "
                 "WHERE x.sha256 = :a AND y.sha256 = :b"),
            {"a": a.sha256, "b": b.sha256},
        )  # fmt: skip
    assert stored is not None and stored.phash == a.phash
    assert a.phash and b.phash and in_db == distance(a.phash, b.phash)


async def test_undecodable_images_are_stored_without_a_phash(
    db: Database, store: FilesystemBlobStore
) -> None:
    case_id = await make_case(db)
    broken = PNG[:40]  # a PNG signature and header, then nothing
    async with db.session() as s, s.begin():
        ref = await capture_bytes(s, store, case_id=case_id, data=broken, provenance=UPLOAD)
    assert ref.mime.startswith("image/") and ref.phash is None


async def test_evd004_archive_urls_are_metadata_beside_an_unchanged_blob(
    db: Database, store: FilesystemBlobStore
) -> None:
    case_id = await make_case(db)
    manifest = b'{"format": "heimdall.page_capture/1"}\n'
    capture = Provenance(origin="capture", actor="adapter:capture_page", original_name="capture.json")
    async with db.session() as s, s.begin():
        ref = await capture_bytes(s, store, case_id=case_id, data=manifest, provenance=capture)
    ia = {"url": "https://web.archive.org/web/20261010171900/https://example.org/", "archived_at": "x"}
    today = {"url": "https://archive.ph/AbCd1", "archived_at": None}
    async with db.session() as s, s.begin():
        await record_archive(
            s,
            sha256=ref.sha256,
            case_id=case_id,
            service="internet_archive",
            entry=ia,
            actor="adapter:capture_page",
        )
    async with db.session() as s, s.begin():
        await record_archive(
            s,
            sha256=ref.sha256,
            case_id=case_id,
            service="archive_today",
            entry=today,
            actor="adapter:capture_page",
        )
    async with db.session() as s:
        item = await s.get(EvidenceItem, (ref.sha256, case_id))
        audits = (
            await s.scalars(
                select(AuditLog).where(
                    AuditLog.subject_id == ref.sha256, AuditLog.action == "evidence.archive"
                )
            )
        ).all()
    assert item is not None and item.archive_urls == {"internet_archive": ia, "archive_today": today}
    assert store.verify(ref.sha256) == ref.sha256  # the blob is untouched
    assert sorted(a.details["service"] for a in audits) == ["archive_today", "internet_archive"]
    with pytest.raises(EvidenceNotFound):
        async with db.session() as s, s.begin():
            await record_archive(
                s, sha256="0" * 64, case_id=case_id, service="x", entry={}, actor="adapter:capture_page"
            )
