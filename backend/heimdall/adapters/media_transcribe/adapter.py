"""media_transcribe (M2.8, AI-005, EVD-008): speech in audio or video of the case, transcribed locally.

ffmpeg decodes the first audio track to 16 kHz mono WAV in scratch, and faster-whisper (a CTranslate2
port of Whisper, ADR-0018) transcribes it in its own process (`engine.py`) on a model baked into the
image; nothing leaves the host. Silence is skipped (VAD). The transcript is captured as WebVTT derived
evidence of the media (`transform` = tool, version, model and parameters), and a `Transcript` result
carries its timed segments. Whisper can also translate the speech into English (`task`). Searching
transcripts arrives with global search (CORE-007, M2.9).
"""

from __future__ import annotations

import asyncio
import hashlib
import sys
from pathlib import Path
from typing import ClassVar, Literal

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_transcribe import engine as engine_module
from heimdall.adapters.media_transcribe.parse import (
    LANGUAGE,
    EngineError,
    Info,
    Segment,
    decode_argv,
    engine_argv,
    out_time_s,
    parse_line,
    parse_probe,
    probe_argv,
    text_of,
    to_vtt,
)
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout

ENGINE = str(Path(engine_module.__file__).resolve())


class TranscribeInput(BaseModel):
    media_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$", title="Audio or video", description="Audio or a video in this case"
    )
    language: str | None = Field(
        default=None,
        pattern=LANGUAGE.pattern,
        title="Language",
        description="Whisper language code, e.g. en, ru, ar; detected when empty",
    )
    task: Literal["transcribe", "translate"] = Field(
        default="transcribe", title="Task", description="translate: English text of any language"
    )


class Transcript(BaseModel):
    media_sha256: str
    transcript_sha256: str | None  # the WebVTT as derived evidence; None when no speech was found
    task: Literal["transcribe", "translate"]
    language: str | None  # spoken language, detected or as given; None without an audio track
    language_probability: float | None
    duration_s: float | None
    model: str
    text: str
    segments: list[Segment]


class MediaTranscribe(Adapter):
    meta = load_meta(__file__)
    Input = TranscribeInput
    Result = Transcript
    _version: ClassVar[str | None] = None
    _model_sha256: ClassVar[dict[str, str]] = {}

    async def run(self, ctx: RunContext, inp: TranscribeInput) -> RunSummary:
        cfg = ctx.config
        model_name = str(cfg["model"])
        params = {
            "compute_type": str(cfg["compute_type"]),
            "threads": int(cfg["threads"]),
            "beam_size": int(cfg["beam_size"]),
            "vad": _flag(cfg["vad"]),
        }
        media = await ctx.read_evidence(inp.media_sha256)
        if media is None:
            raise InvalidInput(f"no evidence {inp.media_sha256[:12]}… in this case")
        if not media.ref.mime.startswith(("audio/", "video/")):
            raise InvalidInput(f"evidence {inp.media_sha256[:12]}… is {media.ref.mime}, not audio or video")
        model_dir = self.model_dir(ctx)
        version = await self.tool_version(ctx)
        model_sha = await self.model_sha256(model_dir)
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled", tool_version=version)

        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        probe_lines: list[str] = []

        async def on_probe(line: str) -> None:
            probe_lines.append(line)

        probe = await run_tool(
            ctx, probe_argv(str(cfg["ffprobe_bin"]), str(media.path)), env=env, on_line=on_probe
        )
        if probe.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        if probe.returncode != 0:
            raise InvalidInput(f"ffprobe can't read this file: {probe.stderr_tail.strip()[-200:]}")
        try:
            info = parse_probe("\n".join(probe_lines))
        except ValueError as exc:
            raise ParseError("unexpected ffprobe output") from exc
        if not info.has_audio:
            await ctx.result(self._empty(inp, model_name, None, info.duration_s))
            return RunSummary(message="no audio track", results=1, tool_version=version)
        duration = info.duration_s

        await ctx.progress(2, "Decoding the audio")
        wav = ctx.scratch_dir / "audio.wav"

        async def on_decode(line: str) -> None:
            done = out_time_s(line)
            if done is not None and duration:
                await ctx.progress(2 + 8 * min(1.0, done / duration), "Decoding the audio")

        decoded = await run_tool(
            ctx, decode_argv(str(cfg["ffmpeg_bin"]), str(media.path), str(wav)), env=env, on_line=on_decode
        )
        if decoded.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        if decoded.returncode != 0 or not wav.exists():
            raise InvalidInput(f"ffmpeg can't decode the audio: {decoded.stderr_tail.strip()[-300:]}")

        await ctx.progress(10, f"Transcribing with Whisper {model_name}")
        segments: list[Segment] = []
        detected: Info | None = None
        failure: EngineError | None = None

        async def on_line(line: str) -> None:
            nonlocal detected, failure
            try:
                item = parse_line(line)
            except EngineError as exc:
                failure = exc
                return
            except (KeyError, TypeError, ValueError):
                return
            if isinstance(item, Info):
                detected = item
                await ctx.progress(12, f"Transcribing ({item.language})")
            elif isinstance(item, Segment):
                segments.append(item)
                total = (detected.duration_s if detected else None) or duration
                if total:
                    shown = _clock(item.end_s)
                    await ctx.progress(12 + 83 * min(1.0, item.end_s / total), f"Transcribed {shown}")

        argv = engine_argv(
            sys.executable, ENGINE, str(model_dir), str(wav.resolve()),
            language=inp.language, task=inp.task, compute_type=params["compute_type"],
            threads=params["threads"], beam_size=params["beam_size"], vad=params["vad"],
        )  # fmt: skip
        threads = str(params["threads"])
        env = tool_env(
            ctx.egress,
            home=str(ctx.scratch_dir),
            extra={"HF_HUB_OFFLINE": "1", "HF_HUB_DISABLE_TELEMETRY": "1", "OMP_NUM_THREADS": threads},
        )
        result = await run_tool(ctx, argv, env=env, cwd=ctx.scratch_dir, on_line=on_line)
        if result.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        if failure is not None:
            raise InvalidInput(str(failure)) if failure.kind == "language" else ParseError(str(failure))
        if result.returncode != 0 or detected is None:
            raise ParseError(f"Whisper failed: {result.stderr_tail.strip()[-300:]}")

        language = inp.language or detected.language
        language_probability = None if inp.language else detected.language_probability
        transcript_sha256: str | None = None
        if segments:
            await ctx.progress(96, "Keeping the transcript as evidence")
            ref = await ctx.capture(
                to_vtt(segments).encode(),
                mime="text/vtt",
                derived_from=inp.media_sha256,
                original_name=f"{inp.media_sha256[:12]}.{'en.' if inp.task == 'translate' else ''}vtt",
                transform={
                    "op": "transcribe",
                    "tool": "faster-whisper",
                    "tool_version": version,
                    "model": model_name,
                    "model_sha256": model_sha,
                    "params": {**params, "task": inp.task, "language": inp.language},
                    "language": language,
                    "language_probability": language_probability,
                },
            )
            transcript_sha256 = ref.sha256
        await ctx.result(
            Transcript(
                media_sha256=inp.media_sha256,
                transcript_sha256=transcript_sha256,
                task=inp.task,
                language=language,
                language_probability=language_probability,
                duration_s=detected.duration_s or duration,
                model=model_name,
                text=text_of(segments),
                segments=segments,
            )
        )
        await ctx.progress(100, "Done")
        found = f"{len(segments)} segments of speech ({language})" if segments else "no speech found"
        return RunSummary(
            message=found, results=1, evidence=1 if transcript_sha256 else 0, tool_version=version
        )

    def _empty(
        self, inp: TranscribeInput, model: str, language: str | None, duration: float | None
    ) -> Transcript:
        return Transcript(
            media_sha256=inp.media_sha256,
            transcript_sha256=None,
            task=inp.task,
            language=language,
            language_probability=None,
            duration_s=duration,
            model=model,
            text="",
            segments=[],
        )

    def model_dir(self, ctx: RunContext) -> Path:
        path = Path(str(ctx.config["models_dir"])) / str(ctx.config["model"])
        if not (path / "model.bin").is_file():
            raise SourceUnavailable(
                f"no Whisper model at {path}; it is baked into the image, or set "
                "HEIMDALL_ADAPTER__MEDIA_TRANSCRIBE__MODELS_DIR (10-runbook)"
            )
        return path

    async def model_sha256(self, model_dir: Path) -> str:
        """SHA-256 of the model weights, for the transcript's transform (NFR-012); cached per process."""
        key = str(model_dir)
        if key not in MediaTranscribe._model_sha256:
            MediaTranscribe._model_sha256[key] = await asyncio.to_thread(
                _file_sha256, model_dir / "model.bin"
            )
        return MediaTranscribe._model_sha256[key]

    async def tool_version(self, ctx: RunContext) -> str:
        """e.g. "faster-whisper 1.2.1 (ctranslate2 4.8.2)", cached per worker process (NFR-012)."""
        if MediaTranscribe._version is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            MediaTranscribe._version = await tool_version(
                [sys.executable, "-I", ENGINE, "--version"], env=env
            )
        return MediaTranscribe._version

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            version = await self.tool_version(ctx)
            model = self.model_dir(ctx)
            return Health(ok=True, detail=f"{version}, model {model.name}")
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))


def _flag(value: object) -> bool:
    """Config booleans arrive as TOML booleans or, from the environment, as strings."""
    if isinstance(value, str):
        return value.strip().lower() in ("1", "true", "yes", "on")
    return bool(value)


def _clock(seconds: float) -> str:
    m, s = divmod(int(seconds), 60)
    h, m = divmod(m, 60)
    return f"{h}:{m:02d}:{s:02d}" if h else f"{m}:{s:02d}"


def _file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()
