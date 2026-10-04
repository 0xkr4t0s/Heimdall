"""Pure parts of media_keyframes (04 §3 rule 2): ffmpeg arguments, its frame log, de-duplication."""

from __future__ import annotations

import re
from dataclasses import dataclass
from typing import Literal

from heimdall.core.imaging import distance

Reason = Literal["first", "scene", "interval"]
_FRAME = re.compile(r"^frame:\s*(\d+)\s+pts:\s*-?\d+\s+pts_time:\s*([-\d.]+)")
_SCORE = re.compile(r"^lavfi\.scene_score=([\d.]+)")
_OUT_TIME = re.compile(r"^out_time_us=(\d+)")


@dataclass(frozen=True)
class Selected:
    index: int  # 1-based, matches the image file number (frame_000001.jpg)
    timestamp_s: float
    scene_score: float | None


def select_expr(interval_s: float, scene_threshold: float) -> str:
    """Keep the first frame, every scene cut, and a frame whenever `interval_s` passed since the
    last kept one (MV-002). One decoding pass does both."""
    return f"eq(n\\,0)+gt(scene\\,{scene_threshold:g})+gte(t-prev_selected_t\\,{interval_s:g})"


def extract_argv(
    ffmpeg: str,
    video: str,
    out_dir: str,
    log: str,
    *,
    interval_s: float,
    scene_threshold: float,
    quality: int,
) -> list[str]:
    return [
        ffmpeg, "-hide_banner", "-nostdin", "-v", "error",
        "-protocol_whitelist", "file,pipe",  # hostile media can't make ffmpeg fetch anything (06 §8)
        "-i", video,
        "-vf", f"select='{select_expr(interval_s, scene_threshold)}',metadata=print:file={log}",
        "-fps_mode", "passthrough",
        "-q:v", str(quality),
        "-progress", "pipe:1",
        f"{out_dir}/frame_%06d.jpg",
    ]  # fmt: skip


def probe_argv(ffprobe: str, video: str) -> list[str]:
    return [
        ffprobe, "-v", "error", "-protocol_whitelist", "file,pipe",
        "-select_streams", "v:0", "-show_entries", "stream=width,height,codec_name:format=duration",
        "-of", "json", video,
    ]  # fmt: skip


def parse_frame_log(text: str) -> list[Selected]:
    """ffmpeg's `metadata=print` log: one `frame:… pts_time:…` line per kept frame, then its tags."""
    frames: list[Selected] = []
    for line in text.splitlines():
        if match := _FRAME.match(line.strip()):
            frames.append(Selected(len(frames) + 1, float(match.group(2)), None))
        elif (match := _SCORE.match(line.strip())) and frames:
            last = frames[-1]
            frames[-1] = Selected(last.index, last.timestamp_s, float(match.group(1)))
    return frames


def reason(frame: Selected, scene_threshold: float) -> Reason:
    if frame.index == 1:
        return "first"
    if frame.scene_score is not None and frame.scene_score > scene_threshold:
        return "scene"
    return "interval"


def out_time_s(line: str) -> float | None:
    """Seconds of video processed, from an ffmpeg `-progress` line."""
    match = _OUT_TIME.match(line)
    return int(match.group(1)) / 1_000_000 if match else None


def keep_distinct(hashes: list[str], max_distance: int) -> list[int]:
    """Indexes of the hashes to keep: each one more than `max_distance` from every kept one."""
    kept: list[int] = []
    for i, h in enumerate(hashes):
        if all(distance(h, hashes[k]) > max_distance for k in kept):
            kept.append(i)
    return kept
