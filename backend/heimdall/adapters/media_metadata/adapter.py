"""media_metadata (M1.3, MV-007): every metadata tag of a case file, as derived evidence.

ExifTool reads all tags (`-a -u`, embedded streams with `-ee`); for video and audio ffprobe adds the
container and stream view. The summary picks out GPS, device and owner, software, and created/
modified timestamps. Tags, ffprobe output and summary are captured together as one JSON item derived
from the file (05 §1: tool output, minus our own file-system details), and the summary is reported as
a `MetadataSummary` result.
"""

from __future__ import annotations

from typing import Any, ClassVar

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_metadata.parse import (
    Summary,
    document,
    exiftool_argv,
    ffprobe_argv,
    parse_exiftool,
    parse_ffprobe,
    summarise,
)
from heimdall.adapters.tool_kit import run_tool, tool_version
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout

PROBED = ("video/", "audio/")


class MetadataInput(BaseModel):
    evidence_sha256: str = Field(pattern=r"^[0-9a-f]{64}$", title="File", description="A file in this case")


class MetadataSummary(Summary):
    evidence_sha256: str
    metadata_sha256: str  # the derived JSON item with every tag
    tag_count: int


class MediaMetadata(Adapter):
    meta = load_meta(__file__)
    Input = MetadataInput
    Result = MetadataSummary
    _version: ClassVar[str | None] = None

    async def run(self, ctx: RunContext, inp: MetadataInput) -> RunSummary:
        cfg = ctx.config
        item = await ctx.read_evidence(inp.evidence_sha256)
        if item is None:
            raise InvalidInput(f"no evidence {inp.evidence_sha256[:12]}… in this case")
        env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
        version = await self.tool_version(ctx)

        await ctx.progress(5, "Reading tags with ExifTool")
        argv = exiftool_argv(str(cfg["exiftool_bin"]), str(item.path), embedded=bool(cfg["embedded"]))
        result = await run_tool(ctx, argv, env=env, collect_stdout=True)
        if result.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        if result.returncode != 0:
            raise ParseError(f"ExifTool failed: {result.stderr_tail.strip()[-300:]}")
        if result.stdout_truncated:
            raise ParseError("ExifTool printed more than the output limit")
        try:
            tags = parse_exiftool(result.stdout)
        except ValueError as exc:
            raise ParseError("unexpected ExifTool output") from exc
        if len(tags) > int(cfg["max_tags"]):
            tags = dict(list(tags.items())[: int(cfg["max_tags"])])

        probe: dict[str, Any] | None = None
        tools = {"exiftool": version}
        if item.ref.mime.startswith(PROBED):
            await ctx.progress(55, "Reading streams with ffprobe")
            probe = await self._probe(ctx, str(item.path), env)
            if probe is None:
                return RunSummary(message="cancelled", tool_version=version)
            tools["ffprobe"] = await tool_version([str(cfg["ffprobe_bin"]), "-version"], env=env)

        summary = summarise(tags, probe)
        ref = await ctx.capture(
            document(inp.evidence_sha256, tags, probe, summary),
            mime="application/json",
            derived_from=inp.evidence_sha256,
            original_name=f"metadata_{inp.evidence_sha256[:12]}.json",
            transform={
                "op": "metadata",
                "tool": "exiftool",
                "tool_version": version,
                "tools": tools,
                "params": {"embedded": bool(cfg["embedded"])},
            },
        )
        await ctx.result(
            MetadataSummary(
                **summary.model_dump(),
                evidence_sha256=inp.evidence_sha256,
                metadata_sha256=ref.sha256,
                tag_count=len(tags),
            )
        )
        found = [
            name
            for name, present in (
                ("GPS", summary.gps is not None),
                ("device", bool(summary.device)),
                ("software", bool(summary.software)),
                ("timestamps", bool(summary.timestamps)),
            )
            if present
        ]
        return RunSummary(
            message=f"{len(tags)} tags" + (f"; found {', '.join(found)}" if found else ""),
            results=1,
            evidence=1,
            tool_version=version,
        )

    async def _probe(self, ctx: RunContext, path: str, env: dict[str, str]) -> dict[str, Any] | None:
        result = await run_tool(ctx, ffprobe_argv(str(ctx.config["ffprobe_bin"]), path), env=env,
                                collect_stdout=True)  # fmt: skip
        if result.cancelled:
            return None
        if result.returncode != 0:
            # ExifTool's tags still stand; a damaged stream just has no ffprobe view.
            ctx.log.warning("ffprobe_failed", detail=result.stderr_tail.strip()[-300:])
            return {"error": result.stderr_tail.strip()[-300:]}
        try:
            return parse_ffprobe(result.stdout)
        except ValueError as exc:
            raise ParseError("unexpected ffprobe output") from exc

    async def tool_version(self, ctx: RunContext) -> str:
        """e.g. "exiftool 13.55", cached per worker process (NFR-012)."""
        if MediaMetadata._version is None:
            env = tool_env(ctx.egress, home=str(ctx.scratch_dir))
            line = await tool_version([str(ctx.config["exiftool_bin"]), "-ver"], env=env)
            MediaMetadata._version = f"exiftool {line.strip()}"
        return MediaMetadata._version

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            return Health(ok=True, detail=await self.tool_version(ctx))
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))
