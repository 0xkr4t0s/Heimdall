"""media_ingest tests (04 §8, 08 §2): MV-008.

1. parse.py on the recorded yt-dlp info JSONs and real error outputs (fixtures/, 2026-10-03).
2. Contract tests: the adapter drives a fake yt-dlp (fixtures/fake_ytdlp.py) as a real
   subprocess, so argv, environment, progress, cancellation and evidence capture are exercised.
3. A live canary (`-m live`): downloads a short public video through the real yt-dlp.
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import sys
from datetime import UTC, date, datetime
from pathlib import Path
from typing import Any

import httpx
import pytest
import respx

from heimdall.adapters.media_ingest import ADAPTER
from heimdall.adapters.media_ingest.adapter import IngestInput, MediaIngest
from heimdall.adapters.media_ingest.parse import (
    MediaItem,
    Unsupported,
    classify_error,
    item_from_info,
    parse_progress,
    pick_media_file,
    scrub_info,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.egress import ResolvedRoute
from heimdall.core.egress import check_public_url as check_url
from heimdall.core.errors import (
    ERROR_CLASSES,
    Blocked,
    InvalidInput,
    ParseError,
    RateLimited,
    SourceUnavailable,
)

FIXTURES = Path(__file__).with_name("fixtures")
TINY_MP4 = FIXTURES / "2026-10-03_tiny.mp4"
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d4948445200000001000000010806000000"
    "1f15c4890000000d49444154789c6360000002000100e221bc330000000049454e44ae426082"
)


def info(name: str) -> dict[str, Any]:
    return json.loads((FIXTURES / f"2026-10-03_{name}_info.json").read_text())


def build(name: str, **kw: Any) -> MediaItem:
    args: dict[str, Any] = {
        "media_sha256": "a" * 64,
        "mime": "video/mp4",
        "size": 1,
        "source_url": "https://example.org/v",
        "metadata_sha256": "b" * 64,
        "tool": "yt-dlp 2026.08.19",
    }
    return item_from_info(info(name), **{**args, **kw})


# ---- parse: platform metadata (MV-008) ---------------------------------------------------------


def test_mv008_twitter_metadata() -> None:
    item = build("twitter")
    assert item.platform == "Twitter"
    assert item.uploader == "SpaceX" and item.uploader_id == "SpaceX"
    assert item.uploader_url == "https://twitter.com/SpaceX"
    assert item.title is not None and item.title.startswith("SpaceX - At dawn")
    assert item.description is not None and "Starship" in item.description
    assert item.upload_date == date(2023, 12, 7)
    assert item.timestamp == datetime(2023, 12, 7, 18, 9, 33, tzinfo=UTC)
    assert item.webpage_url == "https://x.com/SpaceX/status/1732824684683784516"
    assert (item.width, item.height) == (1920, 1080)
    assert item.duration_s == pytest.approx(114.322)
    assert item.like_count == 33874 and item.repost_count == 6572
    assert item.kind == "video" and item.origin == "download"


def test_mv008_dailymotion_metadata() -> None:
    item = build("dailymotion")
    assert (item.platform, item.platform_id) == ("Dailymotion", "x5kesuj")
    assert item.uploader == "Deadline" and item.uploader_id == "x1xm8ri"
    assert item.upload_date == date(2017, 5, 1)
    assert item.tags == ["hollywood", "celeb", "celebrity", "movies", "red carpet"]
    assert item.vcodec == "avc1.42001e" and item.acodec == "mp4a.40.2"


def test_mv008_archiveorg_edge_case_sparse_metadata() -> None:
    """archive.org: no uploader_id/url, no view counts, a float duration, ogv container."""
    item = build("archiveorg", mime="video/ogg")
    assert item.platform == "ArchiveOrg"
    assert item.uploader_id is None and item.uploader_url is None and item.view_count is None
    assert item.upload_date == date(2006, 2, 4)
    assert item.duration_s == pytest.approx(370.2)
    assert item.tags == []


def test_parse_empty_info_and_bad_values() -> None:
    item = item_from_info(
        {"upload_date": "2023-12-07", "timestamp": "soon", "tags": "x", "width": True},
        media_sha256="a" * 64,
        mime="image/jpeg",
        size=1,
        source_url="https://example.org/i",
        metadata_sha256=None,
        tool=None,
    )
    assert item.kind == "image"
    assert item.upload_date is None and item.timestamp is None and item.tags == [] and item.width is None


def test_parse_rejects_non_media_download() -> None:
    with pytest.raises(ParseError):
        build("twitter", mime="text/html")


def test_scrub_info_drops_cookies_at_any_depth() -> None:
    raw = info("archiveorg")
    assert "cookies" in raw
    cleaned = scrub_info({**raw, "formats": [{"cookies": "a=b", "url": "u"}]})
    assert "cookies" not in json.dumps(cleaned)
    assert cleaned["formats"] == [{"url": "u"}] and cleaned["title"] == raw["title"]


def test_parse_progress() -> None:
    assert parse_progress("HDPROGRESS 1024 2048 NA") == (1024, 2048)
    assert parse_progress("HDPROGRESS 10 NA 4096.5") == (10, 4096)
    assert parse_progress("HDPROGRESS NA NA NA") is None
    assert parse_progress("[download] Destination: media.mp4") is None


def test_pick_media_file() -> None:
    assert pick_media_file(["media.info.json", "media.webm"]) == "media.webm"
    assert pick_media_file(["media.info.json", "media.mp4.part"]) is None
    with pytest.raises(ParseError):
        pick_media_file(["media.f1.mp4", "media.f2.m4a", "media.info.json"])


@pytest.mark.parametrize(
    "case",
    json.loads((FIXTURES / "2026-10-03_ytdlp_errors.json").read_text())["cases"],
    ids=lambda c: c["name"],
)
def test_classify_real_ytdlp_errors(case: dict[str, str]) -> None:
    err = classify_error(case["stderr"])
    expected = Unsupported if case["expect"] == "Unsupported" else ERROR_CLASSES[case["expect"]]
    assert type(err) is expected
    assert not err.message.startswith("ERROR") and len(err.message) <= 500


@pytest.mark.parametrize(
    "url",
    [
        "http://redis:6379/",
        "http://127.0.0.1:8080/api/health",
        "http://10.1.2.3/v.mp4",
        "http://[::1]/",
        "http://169.254.169.254/latest/meta-data",
        "http://api.internal/x",
    ],
)
def test_check_url_refuses_internal_hosts(url: str) -> None:
    with pytest.raises(InvalidInput):
        check_url(url)


def test_check_url_allows_public_hosts() -> None:
    check_url("https://x.com/SpaceX/status/1732824684683784516")
    check_url("http://93.184.215.14/v.mp4")


# ---- contract ----------------------------------------------------------------------------------


@pytest.fixture
def fake_bin(tmp_path: Path) -> str:
    MediaIngest._tool_version = None  # pyright: ignore[reportPrivateUsage]
    script = tmp_path / "yt-dlp"
    script.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{FIXTURES / "fake_ytdlp.py"}" "$@"\n')
    script.chmod(0o755)
    return str(script)


def make_ctx(tmp_path: Path, fake_bin: str, **kw: Any) -> FakeContext:
    config = {**ADAPTER.meta.config, "ytdlp_bin": fake_bin}
    return FakeContext(ADAPTER, scratch=tmp_path / "scratch", config=config, **kw)


def call(ctx: FakeContext) -> dict[str, Any]:
    return json.loads((ctx.scratch_dir / "ytdlp-call.json").read_text())


async def test_mv008_download_captures_media_and_metadata(tmp_path: Path, fake_bin: str) -> None:
    ctx = make_ctx(tmp_path, fake_bin)
    summary = await ADAPTER.run(ctx, IngestInput(url="https://x.com/SpaceX/status/ok"))  # type: ignore[arg-type]

    assert summary.results == 1 and summary.evidence == 2 and summary.tool_version == "yt-dlp 2026.08.19"
    assert ctx.tokens == 1
    media, meta = ctx.captures
    assert media["sha256"] == hashlib.sha256(TINY_MP4.read_bytes()).hexdigest()
    assert media["origin"] == meta["origin"] == "download"
    assert media["source_url"] == "https://x.com/SpaceX/status/1732824684683784516"
    assert media["original_name"] == "Twitter-1732820284301058052.mp4"
    stored_info = json.loads(ctx.blobs[meta["sha256"]])
    assert stored_info["uploader"] == "SpaceX"
    assert "SECRET-SESSION" not in ctx.blobs[meta["sha256"]].decode()  # 06 §7

    (item,) = ctx.results
    assert isinstance(item, MediaItem)
    assert item.media_sha256 == media["sha256"] and item.metadata_sha256 == meta["sha256"]
    assert item.mime == "video/mp4" and item.kind == "video" and item.uploader == "SpaceX"
    assert item.source_url == "https://x.com/SpaceX/status/ok"
    pcts = [p for p, _ in ctx.progress_calls]
    assert pcts == sorted(pcts) and pcts[-1] == 100 and any(2 < p < 92 for p in pcts)


async def test_ytdlp_gets_scrubbed_env_and_route_proxy(
    tmp_path: Path, fake_bin: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    """NFR-008/NFR-009: the subprocess sees the run's proxy and none of the worker's secrets."""
    monkeypatch.setenv("HEIMDALL_DB__URL", "postgresql://user:hunter2@db/heimdall")
    monkeypatch.setenv("HTTPS_PROXY", "http://ambient-proxy:3128")
    route = ResolvedRoute(label="vpn", proxy="http://gluetun:8888")
    ctx = make_ctx(tmp_path, fake_bin, route=route)
    await ADAPTER.run(ctx, IngestInput(url="https://x.com/a/status/ok"))  # type: ignore[arg-type]
    rec = call(ctx)
    argv, env = rec["argv"], rec["env"]
    assert argv[argv.index("--proxy") + 1] == "http://gluetun:8888"
    assert env["HTTPS_PROXY"] == env["ALL_PROXY"] == "http://gluetun:8888"
    assert not any(k.startswith("HEIMDALL_") for k in env)
    assert "hunter2" not in json.dumps(env)
    assert "--ignore-config" in argv and "--no-playlist" in argv
    assert argv[-2:] == ["--", "https://x.com/a/status/ok"]


async def test_direct_route_forces_no_proxy(
    tmp_path: Path, fake_bin: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("HTTPS_PROXY", "http://ambient-proxy:3128")
    ctx = make_ctx(tmp_path, fake_bin)
    await ADAPTER.run(ctx, IngestInput(url="https://x.com/a/status/ok"))  # type: ignore[arg-type]
    argv, env = call(ctx)["argv"], call(ctx)["env"]
    assert argv[argv.index("--proxy") + 1] == ""
    assert "HTTPS_PROXY" not in env and "https_proxy" not in env


@pytest.mark.parametrize(
    ("mode", "error"),
    [("ratelimit", RateLimited), ("bot", Blocked), ("two", ParseError), ("nofile", ParseError)],
)
async def test_typed_errors(tmp_path: Path, fake_bin: str, mode: str, error: type[Exception]) -> None:
    ctx = make_ctx(tmp_path, fake_bin)
    with pytest.raises(error):
        await ADAPTER.run(ctx, IngestInput(url=f"https://example.org/v/{mode}"))  # type: ignore[arg-type]
    assert ctx.results == [] and ctx.captures == []


async def test_too_large_is_invalid_input(tmp_path: Path, fake_bin: str) -> None:
    ctx = make_ctx(tmp_path, fake_bin)
    with pytest.raises(InvalidInput, match="max-filesize"):
        await ADAPTER.run(ctx, IngestInput(url="https://example.org/v/toolarge"))  # type: ignore[arg-type]


async def test_error_messages_never_contain_the_proxy(tmp_path: Path, fake_bin: str) -> None:
    route = ResolvedRoute(label="vpn", proxy="http://user:pass@gluetun:8888")
    ctx = make_ctx(tmp_path, fake_bin, route=route)
    with pytest.raises(SourceUnavailable) as exc_info:
        await ADAPTER.run(ctx, IngestInput(url="https://example.org/v/proxyerr"))  # type: ignore[arg-type]
    assert "pass@" not in str(exc_info.value) and "<proxy>" in str(exc_info.value)


async def test_core005_cancel_kills_ytdlp(tmp_path: Path, fake_bin: str) -> None:
    ctx = make_ctx(tmp_path, fake_bin)
    task = asyncio.create_task(ADAPTER.run(ctx, IngestInput(url="https://example.org/v/hang")))  # type: ignore[arg-type]
    for _ in range(100):
        if ctx.progress_calls[-1:] and ctx.progress_calls[-1][0] > 1:
            break
        await asyncio.sleep(0.05)
    ctx.cancelled.set()
    summary = await asyncio.wait_for(task, timeout=5)  # well inside the 10 s budget
    assert summary.message == "cancelled" and ctx.captures == []


async def test_hard_cancel_leaves_no_ytdlp_running(tmp_path: Path, fake_bin: str) -> None:
    """The runner's hard cancel (asyncio.CancelledError) must also kill the subprocess."""
    ctx = make_ctx(tmp_path, fake_bin)
    task = asyncio.create_task(ADAPTER.run(ctx, IngestInput(url="https://example.org/v/hang")))  # type: ignore[arg-type]
    for _ in range(100):
        if (ctx.scratch_dir / "ytdlp-call.json").exists():
            break
        await asyncio.sleep(0.05)
    await asyncio.sleep(0.2)
    task.cancel()
    with pytest.raises(asyncio.CancelledError):
        await task
    with pytest.raises(ProcessLookupError):  # killed and reaped
        os.kill(call(ctx)["pid"], 0)


async def test_unsupported_url_falls_back_to_direct_image(tmp_path: Path, fake_bin: str) -> None:
    url = "https://images.example.org/unsupported"
    async with httpx.AsyncClient() as client:
        ctx = make_ctx(tmp_path, fake_bin, http=client)
        with respx.mock:
            respx.get(url).respond(200, content=PNG, headers={"Content-Type": "image/png", "ETag": '"x"'})
            summary = await ADAPTER.run(ctx, IngestInput(url=url))  # type: ignore[arg-type]
    assert summary.evidence == 2
    media, meta = ctx.captures
    assert ctx.blobs[media["sha256"]] == PNG
    descriptor = json.loads(ctx.blobs[meta["sha256"]])
    assert descriptor["status"] == 200 and descriptor["headers"]["etag"] == '"x"'
    assert descriptor["egress_route"] == "direct"
    (item,) = ctx.results
    assert isinstance(item, MediaItem)
    assert item.kind == "image" and item.platform == "direct" and item.mime == "image/png"


async def test_unsupported_url_that_is_not_an_image(tmp_path: Path, fake_bin: str) -> None:
    url = "https://example.org/page/unsupported"
    async with httpx.AsyncClient() as client:
        ctx = make_ctx(tmp_path, fake_bin, http=client)
        with respx.mock:
            respx.get(url).respond(200, text="<html></html>", headers={"Content-Type": "text/html"})
            with pytest.raises(InvalidInput, match="unsupported URL"):
                await ADAPTER.run(ctx, IngestInput(url=url))  # type: ignore[arg-type]
    assert ctx.captures == []


async def test_direct_image_size_limit(tmp_path: Path, fake_bin: str) -> None:
    url = "https://images.example.org/big/unsupported"
    async with httpx.AsyncClient() as client:
        ctx = make_ctx(tmp_path, fake_bin, http=client)
        ctx.config["max_image_mb"] = 0
        with respx.mock:
            respx.get(url).respond(200, content=PNG, headers={"Content-Type": "image/png"})
            with pytest.raises(InvalidInput, match="larger than"):
                await ADAPTER.run(ctx, IngestInput(url=url))  # type: ignore[arg-type]


async def test_uploaded_video_is_described_without_network(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER, scratch=tmp_path)
    ev = ctx.add_evidence(TINY_MP4, mime="video/mp4", original_name="clip.mp4")
    summary = await ADAPTER.run(ctx, IngestInput(evidence_sha256=ev.ref.sha256))
    (item,) = ctx.results
    assert isinstance(item, MediaItem)
    assert (item.media_sha256, item.kind, item.origin, item.title) == (
        ev.ref.sha256,
        "video",
        "upload",
        "clip.mp4",
    )
    assert summary.evidence == 0 and ctx.captures == [] and ctx.tokens == 0


async def test_uploaded_non_media_and_unknown_evidence(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER, scratch=tmp_path)
    doc = tmp_path / "notes.txt"
    doc.write_text("hello")
    ev = ctx.add_evidence(doc, mime="text/plain")
    with pytest.raises(InvalidInput, match="not a video or image"):
        await ADAPTER.run(ctx, IngestInput(evidence_sha256=ev.ref.sha256))
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, IngestInput(evidence_sha256="c" * 64))


def test_input_needs_exactly_one_source() -> None:
    with pytest.raises(ValueError, match="exactly one"):
        IngestInput()
    with pytest.raises(ValueError, match="exactly one"):
        IngestInput(url="https://x.com/a", evidence_sha256="a" * 64)  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="URL"):
        IngestInput(url="file:///etc/passwd")  # type: ignore[arg-type]


async def test_internal_url_rejected_before_any_work(tmp_path: Path, fake_bin: str) -> None:
    ctx = make_ctx(tmp_path, fake_bin)
    with pytest.raises(InvalidInput):
        await ADAPTER.run(ctx, IngestInput(url="http://redis:6379/"))  # type: ignore[arg-type]
    assert ctx.tokens == 0


# ---- live canary -------------------------------------------------------------------------------

# A short, public-domain clip on a platform that serves datacenter IPs (2026-10-03). YouTube and
# Vimeo refuse unauthenticated datacenter traffic, so they make poor canaries.
CANARY_URL = "https://www.dailymotion.com/video/x5kesuj"


@pytest.mark.live
async def test_canary(tmp_path: Path) -> None:
    MediaIngest._tool_version = None  # pyright: ignore[reportPrivateUsage]
    # Run it through a route's proxy like production: HEIMDALL_CANARY_PROXY=http://host:port
    proxy = os.environ.get("HEIMDALL_CANARY_PROXY")
    ctx = FakeContext(ADAPTER, scratch=tmp_path, route=ResolvedRoute(label="canary", proxy=proxy))
    summary = await ADAPTER.run(ctx, IngestInput(url=CANARY_URL))  # type: ignore[arg-type]
    (item,) = ctx.results
    assert isinstance(item, MediaItem)
    assert summary.evidence == 2 and item.kind == "video" and item.uploader and item.upload_date
