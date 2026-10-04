"""media_keyframes (M1.2, MV-002, EVD-008): keyframes of a case video as derived evidence.

One ffmpeg pass keeps the first frame, every scene cut and a frame each `interval_s` since the last
kept one, logging each kept frame's timestamp and scene score. Frames within `max_distance` pHash
bits of an earlier kept frame are dropped. Each remaining frame is captured as derived evidence
(`derived_from` = the video, `transform` = tool, version, timestamp, reason and parameters), and
reported as a `Keyframe` result for the frame picker (MV-001).
"""

from __future__ import annotations

import asyncio
import json
from typing import ClassVar, Literal

from PIL import Image
from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_keyframes.parse import (
    extract_argv,
    keep_distinct,
    out_time_s,
    parse_frame_log,
    probe_argv,
    reason,
)
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout
from heimdall.core.imaging import phash


class KeyframesInput(BaseModel):
    video_sha256: str = Field(pattern=r"^[0-9a-f]{64}$", title="Video", description="A video in this case")
    interval_s: float | None = Field(default=None, gt=0, le=600, title="Interval (s)")
    scene_threshold: float | None = Field(default=None, gt=0, lt=1, title="Scene threshold")
    max_distance: int | None = Field(default=None, ge=0, le=32, title="Duplicate distance")


class Keyframe(BaseModel):
    sha256: str  # the frame's evidence item
    video_sha256: str
    timestamp_s: float  # position in the source video (MV-002)
    reason: Literal["first", "scene", "interval"]
    scene_score: float | None
    phash: str
    width: int
    height: int


class MediaKeyframes(Adapter):
    meta = load_meta(__file__)
    Input = KeyframesInput
    Result = Keyframe
    _version: ClassVar[str | None] = None

    async def run(self, ctx: RunContext, inp: KeyframesInput) -> RunSummary:
        cfg = ctx.config
        interval = inp.interval_s or float(cfg["interval_s"])
        threshold = inp.scene_threshold or float(cfg["scene_threshold"])
        max_distance = inp.max_distance if inp.max_distance is not None else int(cfg["max_distance"])
        quality = int(cfg["jpeg_quality"])

        video = await ctx.read_evidence(inp.video_sha256)
        if video is None:
            raise InvalidInput(f"no evidence {inp.video_sha256[:12]}… in this case")
        if not video.ref.mime.startswith("video/"):
            raise InvalidInput(f"evidence {inp.video_sha256[:12]}… is {video.ref.mime}, not a video")
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        version = await self.tool_version(ctx)
        duration = await self._duration(ctx, str(video.path), env)

        out_dir = ctx.scratch_dir / "frames"
        out_dir.mkdir(parents=True, exist_ok=True)
        log = ctx.scratch_dir / "frames.txt"
        await ctx.progress(2, "Finding scene cuts and interval frames")
        last_pct = 0.0

        async def on_line(line: str) -> None:
            nonlocal last_pct
            done = out_time_s(line)
            if done is not None and duration:
                pct = 2 + 68 * min(1.0, done / duration)
                if pct - last_pct >= 2:
                    last_pct = pct
                    await ctx.progress(pct, f"Scanned {done:.0f} of {duration:.0f} s")

        argv = extract_argv(
            str(cfg["ffmpeg_bin"]), str(video.path), str(out_dir), str(log),
            interval_s=interval, scene_threshold=threshold, quality=quality,
        )  # fmt: skip
        result = await run_tool(ctx, argv, env=env, on_line=on_line)
        if result.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        if result.returncode != 0:
            raise ParseError(f"ffmpeg failed: {result.stderr_tail.strip()[-300:]}")
        selected = parse_frame_log(log.read_text() if log.exists() else "")
        if not selected:
            raise ParseError("ffmpeg kept no frames")

        await ctx.progress(72, f"De-duplicating {len(selected)} frames")
        paths = [out_dir / f"frame_{f.index:06d}.jpg" for f in selected]
        hashes = await asyncio.to_thread(lambda: [phash(p) for p in paths])
        kept = keep_distinct(hashes, max_distance)
        capped = len(kept) > int(cfg["max_frames"])
        kept = kept[: int(cfg["max_frames"])]

        params = {"interval_s": interval, "scene_threshold": threshold, "max_distance": max_distance,
                  "jpeg_quality": quality}  # fmt: skip
        for n, i in enumerate(kept, start=1):
            if ctx.cancelled.is_set():
                break
            frame, path, digest = selected[i], paths[i], hashes[i]
            why = reason(frame, threshold)
            with Image.open(path) as img:
                width, height = img.size
            ref = await ctx.capture(
                path,
                mime="image/jpeg",
                derived_from=inp.video_sha256,
                original_name=f"frame_{frame.timestamp_s:010.3f}s.jpg",
                transform={
                    "op": "keyframe",
                    "tool": "ffmpeg",
                    "tool_version": version,
                    "timestamp_s": frame.timestamp_s,
                    "reason": why,
                    "scene_score": frame.scene_score,
                    "phash": digest,
                    "params": params,
                },
            )
            await ctx.result(
                Keyframe(
                    sha256=ref.sha256,
                    video_sha256=inp.video_sha256,
                    timestamp_s=frame.timestamp_s,
                    reason=why,
                    scene_score=frame.scene_score,
                    phash=digest,
                    width=width,
                    height=height,
                )
            )
            await ctx.progress(72 + 28 * n / len(kept), f"{n} of {len(kept)} frames saved")

        dropped = len(selected) - len(kept)
        note = f" (capped at {cfg['max_frames']})" if capped else ""
        return RunSummary(
            message=f"{len(kept)} keyframes from {len(selected)} candidates, {dropped} dropped{note}",
            results=len(kept),
            evidence=len(kept),
            tool_version=version,
        )

    async def _duration(self, ctx: RunContext, video: str, env: dict[str, str]) -> float | None:
        result = await run_tool(ctx, probe_argv(str(ctx.config["ffprobe_bin"]), video), env=env)
        if result.cancelled:
            return None  # the extraction step sees the cancellation and stops
        if result.returncode != 0:
            raise InvalidInput(f"ffprobe can't read this video: {result.stderr_tail.strip()[-200:]}")
        try:
            info = json.loads(result.stdout_tail)
        except ValueError as exc:
            raise ParseError("unexpected ffprobe output") from exc
        if not info.get("streams"):
            raise InvalidInput("the file has no video stream")
        raw = info.get("format", {}).get("duration")
        return float(raw) if raw else None

    async def tool_version(self, ctx: RunContext) -> str:
        """e.g. "ffmpeg 5.1.6-0+deb12u1", cached per worker process (NFR-012)."""
        if MediaKeyframes._version is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            line = await tool_version([str(ctx.config["ffmpeg_bin"]), "-version"], env=env)
            parts = line.split()
            MediaKeyframes._version = f"ffmpeg {parts[2]}" if len(parts) > 2 else line
        return MediaKeyframes._version

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            return Health(ok=True, detail=await self.tool_version(ctx))
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))
