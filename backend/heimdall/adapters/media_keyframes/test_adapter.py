"""media_keyframes tests (08 §3 Media): MV-002 on a 60 s video with 3 known scene cuts, run through
real ffmpeg (CI installs it), plus the pure parts on ffmpeg's recorded frame log.

The fixture video: four 15 s scenes (static SMPTE bars, animated testsrc2, static RGB test card,
slowly zooming Mandelbrot), 320x180 at 10 fps, cuts at 15, 30 and 45 s:
    ffmpeg -f lavfi -i smptebars=size=320x180:rate=10:duration=15 \\
      -f lavfi -i testsrc2=size=320x180:rate=10:duration=15 \\
      -f lavfi -i rgbtestsrc=size=320x180:rate=10:duration=15 \\
      -f lavfi -i "mandelbrot=size=320x180:rate=10,trim=duration=15" \\
      -filter_complex "[0:v][1:v][2:v][3:v]concat=n=4:v=1:a=0,format=yuv420p[v]" -map "[v]" \\
      -c:v libx264 -preset veryslow -crf 20 -g 300 2026-10-04_four_scenes.mp4
"""

from __future__ import annotations

import hashlib
from pathlib import Path

import pytest

from heimdall.adapters.media_keyframes import ADAPTER
from heimdall.adapters.media_keyframes.adapter import Keyframe, KeyframesInput
from heimdall.adapters.media_keyframes.parse import (
    Selected,
    keep_distinct,
    out_time_s,
    parse_frame_log,
    reason,
    select_expr,
)
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import InvalidInput

FIXTURES = Path(__file__).parent / "fixtures"
VIDEO = FIXTURES / "2026-10-04_four_scenes.mp4"
LOG = (FIXTURES / "2026-10-04_four_scenes_frames.log").read_text()
VIDEO_SHA = hashlib.sha256(VIDEO.read_bytes()).hexdigest()
CUTS = (15.0, 30.0, 45.0)


# ---- pure parts ----


def test_frame_log_from_ffmpeg() -> None:
    frames = parse_frame_log(LOG)
    assert frames[0] == Selected(1, 0.0, 0.0)
    assert [f.index for f in frames] == list(range(1, len(frames) + 1))
    cuts = [f for f in frames if reason(f, 0.3) == "scene"]
    assert [f.timestamp_s for f in cuts] == list(CUTS)
    assert all(f.scene_score and f.scene_score > 0.7 for f in cuts)
    assert reason(frames[0], 0.3) == "first" and reason(frames[1], 0.3) == "interval"


def test_select_expression_and_progress_lines() -> None:
    assert select_expr(2, 0.3) == "eq(n\\,0)+gt(scene\\,0.3)+gte(t-prev_selected_t\\,2)"
    assert out_time_s("out_time_us=15000000") == 15.0
    assert out_time_s("frame=10") is None


def test_mv002_near_duplicates_are_dropped_against_every_kept_frame() -> None:
    hashes = [
        "0000000000000000",
        "0000000000000003",
        "ffffffffffffffff",
        "000000000000003f",
        "0000000000000001",
    ]
    # 2 bits from #0: dropped; #3 is 6 bits from #0: dropped; #4 is 1 bit from #0: dropped.
    assert keep_distinct(hashes, 6) == [0, 2]
    assert keep_distinct(hashes, 0) == [0, 1, 2, 3, 4]


# ---- the adapter with real ffmpeg ----


def context(tmp_path: Path) -> FakeContext:
    ctx = FakeContext(ADAPTER, scratch=tmp_path / "scratch")
    ctx.add_evidence(VIDEO, mime="video/mp4")
    return ctx


async def test_mv002_each_scene_kept_static_scenes_once_with_timestamps(tmp_path: Path) -> None:
    ctx = context(tmp_path)
    summary = await ADAPTER.run(ctx, KeyframesInput(video_sha256=VIDEO_SHA))
    frames = [r for r in ctx.results if isinstance(r, Keyframe)]
    assert summary.results == len(frames) == len(ctx.captures) > 0
    times = [f.timestamp_s for f in frames]
    assert times == sorted(times)
    # Every scene is represented, and each cut is found at its exact time.
    for start in (0.0, *CUTS):
        assert any(start <= t < start + 15 for t in times), start
    assert {f.timestamp_s for f in frames if f.reason == "scene"} == set(CUTS)
    # The two static scenes (bars, RGB card) are near-identical throughout: one frame each.
    assert sum(0 <= t < 15 for t in times) == 1
    assert sum(30 <= t < 45 for t in times) == 1
    assert (
        "dropped" in summary.message and summary.tool_version and summary.tool_version.startswith("ffmpeg ")
    )


async def test_evd008_frames_are_derived_evidence_with_their_transform(tmp_path: Path) -> None:
    ctx = context(tmp_path)
    await ADAPTER.run(ctx, KeyframesInput(video_sha256=VIDEO_SHA, interval_s=5))
    first = ctx.captures[0]
    assert first["derived_from"] == VIDEO_SHA and first["mime"] == "image/jpeg"
    transform = first["transform"]
    assert transform["op"] == "keyframe" and transform["tool"] == "ffmpeg" and transform["reason"] == "first"
    assert transform["params"] == {
        "interval_s": 5.0,
        "scene_threshold": 0.3,
        "max_distance": 6,
        "jpeg_quality": 2,
    }
    assert len(transform["phash"]) == 16 and transform["timestamp_s"] == 0.0
    frame = ctx.results[0]
    assert isinstance(frame, Keyframe) and (frame.width, frame.height) == (320, 180)
    assert ctx.blobs[frame.sha256][:3] == b"\xff\xd8\xff"  # JPEG


async def test_rejects_what_is_not_a_video_of_the_case(tmp_path: Path) -> None:
    ctx = context(tmp_path)
    with pytest.raises(InvalidInput, match="no evidence"):
        await ADAPTER.run(ctx, KeyframesInput(video_sha256="0" * 64))
    note = tmp_path / "note.txt"
    note.write_text("not a video")
    item = ctx.add_evidence(note, mime="text/plain")
    with pytest.raises(InvalidInput, match="not a video"):
        await ADAPTER.run(ctx, KeyframesInput(video_sha256=item.ref.sha256))
    fake = tmp_path / "fake.mp4"
    fake.write_bytes(b"\x00" * 1024)
    item = ctx.add_evidence(fake, mime="video/mp4")
    with pytest.raises(InvalidInput, match="ffprobe"):
        await ADAPTER.run(ctx, KeyframesInput(video_sha256=item.ref.sha256))


async def test_core005_cancelled_before_extraction_stops_cleanly(tmp_path: Path) -> None:
    ctx = context(tmp_path)
    ctx.cancelled.set()
    summary = await ADAPTER.run(ctx, KeyframesInput(video_sha256=VIDEO_SHA))
    assert summary.message == "cancelled" and ctx.captures == []


# ---- canary (08 §5): the installed ffmpeg on the scene-cut video; run with the live canaries ----


@pytest.mark.live
async def test_canary(tmp_path: Path) -> None:
    """No external source: this checks the installed ffmpeg still finds the three cuts, e.g. after a
    tool upgrade (06 §9)."""
    ctx = context(tmp_path)
    summary = await ADAPTER.run(ctx, KeyframesInput(video_sha256=VIDEO_SHA))
    scene_cuts = {r.timestamp_s for r in ctx.results if isinstance(r, Keyframe) and r.reason == "scene"}
    assert scene_cuts == set(CUTS), summary.message
