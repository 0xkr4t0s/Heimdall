"""media_metadata (M1.3, MV-007, EVD-008): every metadata tag of an image or video in the case.

ExifTool reads the file (`-j -G1 -a -n`), and for a video ffprobe adds the container and stream
details. Each tool's JSON is kept as derived evidence of the media item (`transform` = tool, version,
arguments), and one `MediaMetadata` result carries all tags plus the highlights: GPS, device,
software, and created/modified timestamps with where their time zone came from.
"""

from __future__ import annotations

import json
from typing import Any, ClassVar, Literal

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_metadata.parse import (
    Device,
    Gps,
    Timestamp,
    clean_exiftool,
    clean_ffprobe,
    exiftool_argv,
    ffprobe_argv,
    highlights,
)
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout

MAX_OUTPUT = 64 * 1024 * 1024  # bytes of tool JSON we accept; far above any real file's metadata


class MetadataInput(BaseModel):
    media_sha256: str = Field(
        pattern=r"^[0-9a-f]{64}$", title="Image or video", description="An image or video in this case"
    )


class MediaMetadata(BaseModel):
    media_sha256: str
    kind: Literal["image", "video"]
    mime: str
    # MV-007 highlights
    gps: Gps | None
    device: Device | None
    software: list[str]
    created: Timestamp | None
    modified: Timestamp | None
    timestamps: list[Timestamp]
    width: int | None = None
    height: int | None = None
    duration_s: float | None = None
    codecs: list[str] = []
    warnings: list[str] = []
    # everything, as the tools reported it
    tags: dict[str, Any]  # ExifTool, "Group:Tag" → value
    ffprobe: dict[str, Any] | None = None  # format and streams (videos)
    evidence: dict[str, str] = {}  # tool → sha256 of its JSON output, kept as derived evidence


class MediaMetadataAdapter(Adapter):
    meta = load_meta(__file__)
    Input = MetadataInput
    Result = MediaMetadata
    _versions: ClassVar[dict[str, str]] = {}

    async def run(self, ctx: RunContext, inp: MetadataInput) -> RunSummary:
        media = await ctx.read_evidence(inp.media_sha256)
        if media is None:
            raise InvalidInput(f"no evidence {inp.media_sha256[:12]}… in this case")
        mime = media.ref.mime
        if not mime.startswith(("image/", "video/")):
            raise InvalidInput(f"evidence {inp.media_sha256[:12]}… is {mime}, not an image or video")
        kind: Literal["image", "video"] = "video" if mime.startswith("video/") else "image"
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        cfg = ctx.config
        path = str(media.path)
        versions: dict[str, str] = {}

        await ctx.progress(5, "Reading tags with ExifTool")
        versions["exiftool"] = await self._version(ctx, "exiftool")
        raw = await self._json(ctx, exiftool_argv(str(cfg["exiftool_bin"]), path), env, "ExifTool")
        if raw is None:
            return RunSummary(message="cancelled", tool_version=_join(versions))
        try:
            tags = clean_exiftool(raw)
        except ValueError as exc:
            raise ParseError(str(exc)) from exc

        probe: dict[str, Any] | None = None
        if kind == "video":
            await ctx.progress(40, "Reading streams with ffprobe")
            versions["ffprobe"] = await self._version(ctx, "ffprobe")
            raw = await self._json(ctx, ffprobe_argv(str(cfg["ffprobe_bin"]), path), env, "ffprobe")
            if raw is None:
                return RunSummary(message="cancelled", tool_version=_join(versions))
            try:
                probe = clean_ffprobe(raw)
            except ValueError as exc:
                raise ParseError(str(exc)) from exc

        await ctx.progress(70, "Keeping the tool output as evidence")
        evidence: dict[str, str] = {}
        outputs: list[tuple[str, dict[str, Any], list[str]]] = [
            ("exiftool", tags, exiftool_argv("exiftool", "<file>")[1:])
        ]
        if probe is not None:
            outputs.append(("ffprobe", probe, ffprobe_argv("ffprobe", "<file>")[1:]))
        for tool, doc, args in outputs:
            ref = await ctx.capture(
                json.dumps(doc, ensure_ascii=False, indent=2).encode(),
                mime="application/json",
                derived_from=inp.media_sha256,
                original_name=f"{inp.media_sha256[:12]}.{tool}.json",
                transform={"op": "metadata", "tool": tool, "tool_version": versions[tool], "args": args},
            )
            evidence[tool] = ref.sha256

        found = highlights(tags, probe)
        width, height, duration, codecs = _dimensions(tags, probe)
        await ctx.result(
            MediaMetadata(
                media_sha256=inp.media_sha256,
                kind=kind,
                mime=mime,
                width=width,
                height=height,
                duration_s=duration,
                codecs=codecs,
                tags=tags,
                ffprobe=probe,
                evidence=evidence,
                gps=found.gps,
                device=found.device,
                software=found.software,
                created=found.created,
                modified=found.modified,
                timestamps=found.timestamps,
                warnings=found.warnings,
            )
        )
        await ctx.progress(100, "Done")
        notes = [f"{len(tags)} tags"]
        if found.gps:
            notes.append("GPS")
        if found.created:
            notes.append(f"created {found.created.iso}")
        return RunSummary(
            message=", ".join(notes),
            results=1,
            evidence=len(evidence),
            tool_version=_join(versions),
        )

    async def _json(self, ctx: RunContext, argv: list[str], env: dict[str, str], name: str) -> Any | None:
        """The tool's whole stdout parsed as JSON, or None when the run was cancelled."""
        lines: list[str] = []
        size = 0

        async def collect(line: str) -> None:
            nonlocal size
            size += len(line) + 1
            if size <= MAX_OUTPUT:
                lines.append(line)

        result = await run_tool(ctx, argv, env=env, on_line=collect)
        if result.cancelled:
            return None
        if size > MAX_OUTPUT:
            raise ParseError(f"{name} printed more than {MAX_OUTPUT // 2**20} MiB")
        try:
            doc = json.loads("\n".join(lines))
        except ValueError as exc:
            if result.returncode != 0:
                raise InvalidInput(
                    f"{name} can't read this file: {result.stderr_tail.strip()[-200:]}"
                ) from exc
            raise ParseError(f"unexpected {name} output") from exc
        # ExifTool exits 1 with valid JSON (an "Error" tag) for files it can't parse fully.
        return doc

    async def _version(self, ctx: RunContext, tool: Literal["exiftool", "ffprobe"]) -> str:
        """ "ExifTool 12.76" / "ffprobe 5.1.6-0+deb12u1", cached per worker process (NFR-012)."""
        if tool not in MediaMetadataAdapter._versions:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            if tool == "exiftool":
                line = await tool_version([str(ctx.config["exiftool_bin"]), "-ver"], env=env)
                MediaMetadataAdapter._versions[tool] = f"ExifTool {line.strip()}"
            else:
                line = await tool_version([str(ctx.config["ffprobe_bin"]), "-version"], env=env)
                parts = line.split()
                MediaMetadataAdapter._versions[tool] = f"ffprobe {parts[2]}" if len(parts) > 2 else line
        return MediaMetadataAdapter._versions[tool]

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            versions = [await self._version(ctx, "exiftool"), await self._version(ctx, "ffprobe")]
            return Health(ok=True, detail=", ".join(versions))
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))


def _join(versions: dict[str, str]) -> str:
    return ", ".join(versions.values())


def _dimensions(
    tags: dict[str, Any], probe: dict[str, Any] | None
) -> tuple[int | None, int | None, float | None, list[str]]:
    width = height = None
    duration: float | None = None
    codecs: list[str] = []
    size = tags.get("Composite:ImageSize")
    if isinstance(size, str) and len(parts := size.split()) == 2 and all(p.isdigit() for p in parts):
        width, height = int(parts[0]), int(parts[1])
    if probe:
        for stream in probe.get("streams") or []:
            if not isinstance(stream, dict):
                continue
            if codec := stream.get("codec_name"):  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
                codecs.append(str(codec))  # pyright: ignore[reportUnknownArgumentType]
            if stream.get("codec_type") == "video" and width is None:  # pyright: ignore[reportUnknownMemberType]
                w, h = stream.get("width"), stream.get("height")  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
                if isinstance(w, int) and isinstance(h, int):
                    width, height = w, h
        raw = (probe.get("format") or {}).get("duration")
        try:
            duration = float(raw) if raw is not None else None
        except (TypeError, ValueError):
            duration = None
    return width, height, duration, codecs
