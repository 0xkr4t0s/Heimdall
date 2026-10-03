"""media_ingest through the real runner, Postgres and blob store (M1.1, MV-008, EVD-002).

yt-dlp is the fake from the adapter's fixtures, so nothing leaves the machine.
"""

from __future__ import annotations

import asyncio
import hashlib
import sys
import time
from pathlib import Path

import pytest
from redis.asyncio import Redis
from sqlalchemy import select

import heimdall.adapters.media_ingest as media_ingest_pkg
from heimdall.adapters.media_ingest import MediaIngest
from heimdall.adapters.registry import Registry
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.evidence.blobstore import FilesystemBlobStore
from heimdall.evidence.models import EvidenceItem
from heimdall.evidence.service import Provenance, capture_file
from heimdall.jobs.models import AdapterRun, Job, RunResult
from heimdall.jobs.runner import Deps
from heimdall.jobs.service import create_job, load_job
from tests.integration.helpers import InlineEnqueuer, make_case

FIXTURES = Path(media_ingest_pkg.__file__).with_name("fixtures")
TINY_MP4 = FIXTURES / "2026-10-03_tiny.mp4"


@pytest.fixture
def fake_bin(tmp_path: Path) -> str:
    MediaIngest._tool_version = None  # pyright: ignore[reportPrivateUsage]
    script = tmp_path / "yt-dlp"
    fake = FIXTURES / "fake_ytdlp.py"
    script.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{fake}" "$@"\n')
    script.chmod(0o755)
    return str(script)


@pytest.fixture
async def deps(
    monkeypatch: pytest.MonkeyPatch, settings: Settings, db: Database, redis: Redis, fake_bin: str
) -> Deps:
    # A "vpn" route without a proxy: the run's route resolves, and the fake needs no network.
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct":{}, "vpn":{}}')
    settings = Settings()
    registry = Registry([MediaIngest()], environ={"HEIMDALL_ADAPTER__MEDIA_INGEST__YTDLP_BIN": fake_bin})
    enqueuer = InlineEnqueuer()
    d = Deps(db, redis, FilesystemBlobStore(settings.evidence_dir), registry, settings, enqueuer)
    enqueuer.deps = d
    return d


async def run_job(deps: Deps, case_id: str, **inp: str) -> Job:
    job = await create_job(
        deps.db,
        deps.redis,
        deps.enqueuer,
        deps.registry,
        case_id=case_id,
        adapters=["media_ingest"],
        input=inp,
    )
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        async with deps.db.session() as s:
            loaded = await load_job(s, job.id)
        assert loaded is not None
        if loaded.status in {"succeeded", "failed", "partial", "cancelled"}:
            return loaded
        await asyncio.sleep(0.1)
    raise AssertionError("media_ingest job did not finish")


async def test_mv008_url_download_stores_video_and_metadata_as_evidence(deps: Deps) -> None:
    case_id = await make_case(deps.db)
    job = await run_job(deps, case_id, url="https://x.com/SpaceX/status/ok")
    assert job.status == "succeeded"
    async with deps.db.session() as s:
        items = (await s.scalars(select(EvidenceItem).where(EvidenceItem.case_id == case_id))).all()
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == job.id))
        result = await s.scalar(select(RunResult).where(RunResult.run_id == run.id))  # type: ignore[union-attr]
    assert run is not None and result is not None
    by_mime = {i.mime: i for i in items}
    video, meta = by_mime["video/mp4"], by_mime["application/json"]
    assert video.sha256 == hashlib.sha256(TINY_MP4.read_bytes()).hexdigest()
    for item in (video, meta):  # EVD-002 context
        assert item.origin == "download" and item.adapter == "media_ingest" and item.run_id == run.id
        assert item.source_url == "https://x.com/SpaceX/status/1732824684683784516"
    assert run.tool_version == "yt-dlp 2026.08.19" and run.egress_route == "vpn"
    assert result.kind == "MediaItem"
    assert result.payload["media_sha256"] == video.sha256 and result.payload["uploader"] == "SpaceX"
    assert result.payload["metadata_sha256"] == meta.sha256
    # The run's scratch directory is gone, and the stored blob is intact.
    store = deps.store
    assert not list((store.root / "tmp").glob("run-*"))
    assert store.verify(video.sha256) == video.sha256


async def test_mv008_uploaded_video_is_read_from_the_case(deps: Deps, tmp_path: Path) -> None:
    case_id = await make_case(deps.db)
    src = tmp_path / "upload.bin"
    src.write_bytes(TINY_MP4.read_bytes())
    tmp = deps.store.temp_path()
    tmp.write_bytes(src.read_bytes())
    async with deps.db.session() as s, s.begin():
        ref = await capture_file(
            s,
            deps.store,
            case_id=case_id,
            path=tmp,
            provenance=Provenance(origin="upload", actor="operator", original_name="clip.mp4"),
        )
    job = await run_job(deps, case_id, evidence_sha256=ref.sha256)
    assert job.status == "succeeded"
    async with deps.db.session() as s:
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == job.id))
        result = await s.scalar(select(RunResult).where(RunResult.run_id == run.id))  # type: ignore[union-attr]
    assert result is not None
    assert result.payload["origin"] == "upload" and result.payload["title"] == "clip.mp4"
    # Evidence of another case is invisible to this run.
    other = await make_case(deps.db)
    job = await run_job(deps, other, evidence_sha256=ref.sha256)
    async with deps.db.session() as s:
        run = await s.scalar(select(AdapterRun).where(AdapterRun.job_id == job.id))
    assert job.status == "failed" and run is not None and run.error_class == "InvalidInput"
