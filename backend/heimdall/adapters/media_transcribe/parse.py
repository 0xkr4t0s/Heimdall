"""Pure parts of media_transcribe (04 §3 rule 2): ffprobe/ffmpeg/engine arguments, the engine's JSON
lines → segments, and the transcript as WebVTT."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from typing import Any

from pydantic import BaseModel

LANGUAGE = re.compile(r"^[a-z]{2,3}$")  # Whisper's codes: en, ru, ar, haw, yue, ...


class Segment(BaseModel):
    start_s: float
    end_s: float
    text: str
    avg_logprob: float  # Whisper's mean token log-probability; below about -1 is often wrong
    no_speech_prob: float


@dataclass(frozen=True)
class Probe:
    has_audio: bool
    duration_s: float | None


@dataclass(frozen=True)
class Info:
    language: str
    language_probability: float
    duration_s: float


class EngineError(Exception):
    def __init__(self, kind: str, message: str) -> None:
        super().__init__(message)
        self.kind = kind


def probe_argv(ffprobe: str, media: str) -> list[str]:
    return [
        ffprobe, "-v", "error", "-protocol_whitelist", "file,pipe",
        "-show_entries", "stream=index,codec_type:format=duration", "-of", "json", media,
    ]  # fmt: skip


def parse_probe(out: str) -> Probe:
    info = json.loads(out)
    streams = info.get("streams") or []
    raw = (info.get("format") or {}).get("duration")
    try:
        duration = float(raw) if raw not in (None, "N/A") else None
    except ValueError:
        duration = None
    return Probe(any(s.get("codec_type") == "audio" for s in streams), duration)


def decode_argv(ffmpeg: str, media: str, wav: str) -> list[str]:
    """The first audio track as the 16 kHz mono 16-bit PCM Whisper works on."""
    return [
        ffmpeg, "-hide_banner", "-nostdin", "-v", "error",
        "-protocol_whitelist", "file,pipe",  # hostile media can't make ffmpeg fetch anything (06 §8)
        "-i", media,
        "-map", "0:a:0", "-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le",
        "-progress", "pipe:1", "-y", wav,
    ]  # fmt: skip


def engine_argv(
    python: str,
    engine: str,
    model: str,
    wav: str,
    *,
    language: str | None,
    task: str,
    compute_type: str,
    threads: int,
    beam_size: int,
    vad: bool,
) -> list[str]:
    argv = [
        python, "-I", engine, "--model", model, "--task", task, "--compute-type", compute_type,
        "--threads", str(threads), "--beam-size", str(beam_size), "--vad", "on" if vad else "off",
    ]  # fmt: skip
    if language:
        argv += ["--language", language]
    return [*argv, wav]


def parse_line(line: str) -> Info | Segment | None:
    """One line of engine output. Blank segments (Whisper sometimes emits them) and anything that
    isn't the engine's JSON (e.g. a library warning) are None; an `error` line raises EngineError."""
    try:
        obj: Any = json.loads(line)
    except ValueError:
        return None
    if not isinstance(obj, dict):
        return None
    kind = obj.get("type")
    if kind == "error":
        raise EngineError(str(obj.get("kind", "")), str(obj.get("message", "")))
    if kind == "info":
        return Info(str(obj["language"]), float(obj["language_probability"]), float(obj["duration"]))
    if kind == "segment":
        text = " ".join(str(obj["text"]).split())
        if not text:
            return None
        return Segment(
            start_s=float(obj["start"]),
            end_s=float(obj["end"]),
            text=text,
            avg_logprob=float(obj["avg_logprob"]),
            no_speech_prob=float(obj["no_speech_prob"]),
        )
    return None


def out_time_s(line: str) -> float | None:
    """ffmpeg `-progress` lines: how far decoding got."""
    if line.startswith("out_time_us="):
        try:
            return int(line.split("=", 1)[1]) / 1e6
        except ValueError:
            return None
    return None


def timestamp(seconds: float) -> str:
    ms = max(0, round(seconds * 1000))
    h, ms = divmod(ms, 3_600_000)
    m, ms = divmod(ms, 60_000)
    s, ms = divmod(ms, 1000)
    return f"{h:02d}:{m:02d}:{s:02d}.{ms:03d}"


def to_vtt(segments: list[Segment]) -> str:
    """WebVTT: plays as captions under the video in a browser, and stays readable as text."""
    cues = [
        f"{timestamp(s.start_s)} --> {timestamp(s.end_s)}\n{s.text.replace('-->', '->')}" for s in segments
    ]
    return "WEBVTT\n\n" + "\n\n".join(cues) + "\n"


def text_of(segments: list[Segment]) -> str:
    return "\n".join(s.text for s in segments)
