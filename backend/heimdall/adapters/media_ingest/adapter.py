"""media_ingest (M1.1, MV-008): bring a video or image into a case, ready for the media pipeline.

Two inputs:
- `url`: yt-dlp downloads the best available media with its platform metadata. Both the media
  file and yt-dlp's info JSON become evidence (05 §1, origin `download`). A URL no extractor
  supports is fetched once as a direct image link through `ctx.http`.
- `evidence_sha256`: an uploaded file already in the case; it is checked and described, nothing
  is fetched.

yt-dlp runs as a subprocess (04 §6) with a scrubbed environment and the run's egress proxy.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import os
import re
import shutil
import signal
import sys
from collections import deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from pydantic import BaseModel, Field, HttpUrl, model_validator

from heimdall.adapters.base import Adapter, Health, RunContext, RunSummary, load_meta
from heimdall.adapters.media_ingest.parse import (
    INFO_SUFFIX,
    MEDIA_STEM,
    PROGRESS_TEMPLATE,
    MediaItem,
    Unsupported,
    classify_error,
    item_from_info,
    media_kind,
    no_file_error,
    parse_progress,
    pick_media_file,
    redact,
    scrub_info,
)
from heimdall.core.canonical import canonical_json
from heimdall.core.egress import check_public_url as check_url
from heimdall.core.egress import tool_env
from heimdall.core.errors import InvalidInput, ParseError, SourceUnavailable, Timeout
from heimdall.core.timeutil import utcnow

_STDERR_KEEP = 64 * 1024
_CHECK_EVERY_S = 2.0  # cancellation checks while yt-dlp runs (04 §3 rule 5: ≤10 s)
_DIRECT_HEADERS = ("content-type", "content-length", "last-modified", "etag", "date", "server")


@dataclass(frozen=True)
class _ToolRun:
    returncode: int
    stdout: str  # the last non-progress lines
    stderr: str
    cancelled: bool


class IngestInput(BaseModel):
    url: HttpUrl | None = None
    evidence_sha256: str | None = Field(default=None, pattern=r"^[0-9a-f]{64}$")

    @model_validator(mode="after")
    def _exactly_one(self) -> IngestInput:
        if (self.url is None) == (self.evidence_sha256 is None):
            raise ValueError("give exactly one of url or evidence_sha256")
        return self


class MediaIngest(Adapter):
    meta = load_meta(__file__)
    Input = IngestInput
    Result = MediaItem

    _tool_version: str | None = None

    async def run(self, ctx: RunContext, inp: IngestInput) -> RunSummary:
        if inp.evidence_sha256 is not None:
            return await self._from_evidence(ctx, inp.evidence_sha256)
        assert inp.url is not None
        url = str(inp.url)
        check_url(url)
        await ctx.rate.acquire()  # one token per download; yt-dlp's own requests bypass ctx.http
        try:
            return await self._download(ctx, url)
        except Unsupported:
            ctx.log.info("media_ingest.direct_fallback")
            return await self._direct(ctx, url)

    # ---- uploaded evidence -------------------------------------------------------------------

    async def _from_evidence(self, ctx: RunContext, sha256: str) -> RunSummary:
        item = await ctx.read_evidence(sha256)
        if item is None:
            raise InvalidInput(f"no evidence {sha256} in this case")
        kind = media_kind(item.ref.mime)
        if kind is None or kind == "audio":
            raise InvalidInput(f"evidence is {item.ref.mime}, not a video or image")
        await ctx.result(
            MediaItem(
                media_sha256=item.ref.sha256,
                mime=item.ref.mime,
                size=item.ref.size,
                kind=kind,
                origin=item.origin,  # pyright: ignore[reportArgumentType]
                source_url=item.source_url,
                title=item.original_name,
            )
        )
        await ctx.progress(100, f"{kind} ready")
        return RunSummary(message=f"{kind} ready", results=1)

    # ---- yt-dlp ------------------------------------------------------------------------------

    async def _download(self, ctx: RunContext, url: str) -> RunSummary:
        version = await self.tool_version(ctx)
        workdir = ctx.scratch_dir / "ytdlp"
        await asyncio.to_thread(workdir.mkdir, parents=True, exist_ok=True)
        await ctx.progress(1, "resolving media")
        run = await self._run_ytdlp(ctx, self._argv(ctx, url, workdir), workdir)
        if run.cancelled:
            return RunSummary(message="cancelled", tool_version=version)
        stderr, stdout = redact(run.stderr, ctx.egress.proxy), redact(run.stdout, ctx.egress.proxy)
        if run.returncode != 0:
            raise classify_error(stderr)
        names = await asyncio.to_thread(os.listdir, workdir)
        media_name = pick_media_file(names)
        if media_name is None:
            # yt-dlp skips an oversized file with exit code 0 and a notice on stdout.
            raise classify_error(stderr) if "ERROR:" in stderr else no_file_error(stdout)
        info_path = workdir / f"{MEDIA_STEM}{INFO_SUFFIX}"
        if not await asyncio.to_thread(info_path.is_file):
            raise ParseError("yt-dlp did not write its info JSON")
        info = scrub_info(json.loads(await asyncio.to_thread(info_path.read_bytes)))
        if not isinstance(info, dict):
            raise ParseError("yt-dlp info JSON is not an object")

        await ctx.progress(92, "storing evidence")
        webpage_url = str(info.get("webpage_url") or url)  # pyright: ignore[reportUnknownArgumentType]
        media_ref = await ctx.capture(
            workdir / media_name,
            source_url=webpage_url,
            origin="download",
            original_name=_original_name(info, media_name),  # pyright: ignore[reportUnknownArgumentType]
        )
        meta_ref = await ctx.capture(
            canonical_json(info).encode(),
            mime="application/json",
            source_url=webpage_url,
            origin="download",
            original_name=f"{MEDIA_STEM}{INFO_SUFFIX}",
        )
        item = item_from_info(
            info,  # pyright: ignore[reportUnknownArgumentType]
            media_sha256=media_ref.sha256,
            mime=media_ref.mime,
            size=media_ref.size,
            source_url=url,
            metadata_sha256=meta_ref.sha256,
            tool=f"yt-dlp {version}",
        )
        await ctx.result(item)
        await ctx.progress(100, f"downloaded {item.kind} from {item.platform or 'source'}")
        return RunSummary(
            message=f"{item.platform or 'source'}: {item.title or media_name}",
            results=1,
            evidence=2,
            tool_version=f"yt-dlp {version}",
        )

    def _argv(self, ctx: RunContext, url: str, workdir: Path) -> list[str]:
        cfg = ctx.config
        fmt = str(cfg.get("format", "bv*+ba/b"))
        if "+" in fmt and shutil.which("ffmpeg") is None:
            ctx.log.warning("media_ingest.no_ffmpeg", detail="merging disabled; single-file formats only")
            fmt = "b"
        return [
            *_ytdlp_cmd(cfg),
            "--ignore-config",
            "--no-playlist",
            "--no-cache-dir",
            "--no-mtime",
            "--color",
            "never",
            "--newline",
            "--progress",
            "--progress-template",
            PROGRESS_TEMPLATE,
            "--write-info-json",
            "--socket-timeout",
            str(cfg.get("socket_timeout_s", 30)),
            "--retries",
            str(cfg.get("retries", 3)),
            "--max-filesize",
            f"{int(cfg.get('max_filesize_mb', 4096))}M",
            "--proxy",
            ctx.egress.proxy or "",  # "" forces a direct connection, never an ambient proxy
            "-f",
            fmt,
            "-P",
            str(workdir),
            "-o",
            f"{MEDIA_STEM}.%(ext)s",
            "--",
            url,
        ]

    async def _run_ytdlp(self, ctx: RunContext, argv: list[str], workdir: Path) -> _ToolRun:
        """Run yt-dlp, streaming progress, until it exits or the run is cancelled."""
        proc = await asyncio.create_subprocess_exec(
            *argv,
            cwd=workdir,
            env=_env(ctx),
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            start_new_session=True,  # its own process group, so ffmpeg children die with it
        )
        assert proc.stdout is not None
        assert proc.stderr is not None
        stderr_task = asyncio.create_task(_read_tail(proc.stderr))
        stdout_tail: deque[str] = deque(maxlen=50)
        last_pct = -1.0
        cancelled = False
        finished = False
        try:
            while True:
                if ctx.cancelled.is_set():
                    cancelled = True
                    break
                try:
                    raw = await asyncio.wait_for(proc.stdout.readline(), timeout=_CHECK_EVERY_S)
                except TimeoutError:
                    continue
                if not raw:
                    finished = True
                    break
                line = raw.decode(errors="replace")
                progress = parse_progress(line)
                if progress is None:
                    stdout_tail.append(line.rstrip())
                elif progress[1]:
                    pct = 2 + 88 * min(1.0, progress[0] / progress[1])
                    if pct - last_pct >= 2:
                        last_pct = pct
                        await ctx.progress(pct, f"downloading {_mb(progress[0])} of {_mb(progress[1])}")
        finally:
            # stdout closes just before yt-dlp exits; don't kill it in between (see tool_kit).
            if finished and proc.returncode is None:
                with contextlib.suppress(TimeoutError):
                    await asyncio.wait_for(proc.wait(), timeout=10)
            if proc.returncode is None:
                await _kill(proc)
            await proc.wait()
            if not stderr_task.done():
                await asyncio.wait({stderr_task}, timeout=5)
        stderr = stderr_task.result() if stderr_task.done() and not stderr_task.cancelled() else ""
        return _ToolRun(proc.returncode or 0, "\n".join(stdout_tail), stderr, cancelled)

    async def tool_version(self, ctx: RunContext) -> str:
        """`yt-dlp --version`, cached per worker process (04 §3 rule 7)."""
        if MediaIngest._tool_version is None:
            proc = await asyncio.create_subprocess_exec(
                *_ytdlp_cmd(ctx.config),
                "--version",
                env=_env(ctx),
                stdin=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            try:
                out, _ = await asyncio.wait_for(proc.communicate(), timeout=30)
            except TimeoutError as exc:
                await _kill(proc)
                raise Timeout("yt-dlp --version did not answer") from exc
            if proc.returncode != 0:
                raise SourceUnavailable("yt-dlp is not installed or does not start")
            MediaIngest._tool_version = out.decode().strip()
        return MediaIngest._tool_version

    async def healthcheck(self, ctx: RunContext) -> Health:
        try:
            return Health(ok=True, detail=f"yt-dlp {await self.tool_version(ctx)}")
        except (SourceUnavailable, Timeout, OSError) as exc:
            return Health(ok=False, detail=str(exc))

    # ---- direct image link -------------------------------------------------------------------

    async def _direct(self, ctx: RunContext, url: str) -> RunSummary:
        """Fallback for URLs yt-dlp has no extractor for: accept them only as a direct image."""
        limit = int(ctx.config.get("max_image_mb", 100)) * 1024 * 1024
        target = ctx.scratch_dir / "direct.bin"
        async with ctx.http.stream("GET", url) as resp:
            if resp.status_code == 429:
                raise classify_error(f"ERROR: HTTP Error 429 fetching {url}")
            if resp.status_code >= 400:
                raise classify_error(f"ERROR: HTTP Error {resp.status_code} fetching {url}")
            ctype = resp.headers.get("content-type", "").split(";")[0].strip().lower()
            if not ctype.startswith("image/"):
                raise InvalidInput(
                    f"unsupported URL: no extractor matched and it serves {ctype or 'no type'}"
                )
            size = 0
            with await asyncio.to_thread(target.open, "wb") as fh:
                async for chunk in resp.aiter_bytes():
                    size += len(chunk)
                    if size > limit:
                        raise InvalidInput(f"image is larger than {limit // (1024 * 1024)} MB")
                    await asyncio.to_thread(fh.write, chunk)
                    if ctx.cancelled.is_set():
                        return RunSummary(message="cancelled")
            descriptor = {
                "url": url,
                "final_url": str(resp.url),
                "method": "GET",
                "status": resp.status_code,
                "fetched_at": utcnow().isoformat(),
                "egress_route": ctx.egress.label,
                "headers": {k: resp.headers[k] for k in _DIRECT_HEADERS if k in resp.headers},
            }
        final_url = str(descriptor["final_url"])
        media_ref = await ctx.capture(
            target, source_url=final_url, origin="download", original_name=_basename(final_url)
        )
        kind = media_kind(media_ref.mime)
        if kind != "image":
            raise InvalidInput(f"the URL served {media_ref.mime}, not an image")
        meta_ref = await ctx.capture(
            canonical_json(descriptor).encode(),
            mime="application/json",
            source_url=final_url,
            origin="download",
            original_name="request.json",
        )
        await ctx.result(
            MediaItem(
                media_sha256=media_ref.sha256,
                mime=media_ref.mime,
                size=media_ref.size,
                kind=kind,
                origin="download",
                source_url=url,
                webpage_url=final_url,
                metadata_sha256=meta_ref.sha256,
                platform="direct",
            )
        )
        await ctx.progress(100, "downloaded image")
        return RunSummary(message=f"image from {final_url}", results=1, evidence=2)


def _env(ctx: RunContext) -> dict[str, str]:
    # This environment's bin dir first, so yt-dlp finds the pinned deno for YouTube's JS challenges.
    path = f"{Path(sys.executable).parent}{os.pathsep}{os.environ.get('PATH', '/usr/bin:/bin')}"
    return tool_env(ctx.egress, home=str(ctx.scratch_dir), extra={"PATH": path})


def _ytdlp_cmd(config: dict[str, Any]) -> list[str]:
    """The pinned yt-dlp from this environment (pyproject), unless config points elsewhere."""
    custom = config.get("ytdlp_bin")
    return [str(custom)] if custom else [sys.executable, "-m", "yt_dlp"]


async def _read_tail(stream: asyncio.StreamReader) -> str:
    buf = bytearray()
    while chunk := await stream.read(65536):
        buf += chunk
        if len(buf) > _STDERR_KEEP:
            del buf[: len(buf) - _STDERR_KEEP]
    return buf.decode(errors="replace")


async def _kill(proc: asyncio.subprocess.Process) -> None:
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(proc.pid, signal.SIGKILL)
    with contextlib.suppress(ProcessLookupError):
        proc.kill()


def _mb(n: int) -> str:
    return f"{n / 1_048_576:.1f} MB"


def _original_name(info: dict[str, Any], media_name: str) -> str:
    ext = media_name.rsplit(".", 1)[-1]
    parts = [str(info.get(k) or "") for k in ("extractor_key", "id")]
    stem = re.sub(r"[^A-Za-z0-9._-]+", "_", "-".join(p for p in parts if p)) or MEDIA_STEM
    return f"{stem[:120]}.{ext}"


def _basename(url: str) -> str:
    name = url.split("?", 1)[0].rstrip("/").rsplit("/", 1)[-1]
    return re.sub(r"[^A-Za-z0-9._-]+", "_", name)[:120] or "image"
