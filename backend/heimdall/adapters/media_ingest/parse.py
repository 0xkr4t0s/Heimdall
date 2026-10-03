"""Pure functions for media_ingest (04 §3 rule 2): yt-dlp output → normalised results. No I/O."""

from __future__ import annotations

import ipaddress
import re
from datetime import UTC, date, datetime
from typing import Any, Literal
from urllib.parse import urlsplit

from pydantic import BaseModel, Field

from heimdall.core.errors import (
    AdapterError,
    Blocked,
    InvalidInput,
    ParseError,
    RateLimited,
    SourceUnavailable,
)

MediaKind = Literal["video", "image", "audio"]

PROGRESS_PREFIX = "HDPROGRESS"
# Passed to yt-dlp's --progress-template; parse_progress reads it back.
PROGRESS_TEMPLATE = (
    f"download:{PROGRESS_PREFIX} %(progress.downloaded_bytes)s %(progress.total_bytes)s "
    "%(progress.total_bytes_estimate)s"
)
MEDIA_STEM = "media"
INFO_SUFFIX = ".info.json"
_SCRATCH_SUFFIXES = (".part", ".ytdl", ".temp", ".tmp")


class MediaItem(BaseModel):
    """One ingested media file, ready for keyframes (M1.2), metadata (M1.3) or reverse search."""

    media_sha256: str
    mime: str
    size: int
    kind: MediaKind
    origin: Literal["upload", "download", "capture", "api", "derived"]  # the media's evidence origin
    source_url: str | None = None  # what the operator gave us
    webpage_url: str | None = None  # the platform's canonical page for the media
    metadata_sha256: str | None = None  # yt-dlp info JSON, or the HTTP descriptor of a direct download
    platform: str | None = (
        None  # yt-dlp extractor key, e.g. "Twitter", "Dailymotion"; "direct" for a plain link
    )
    platform_id: str | None = None
    title: str | None = None
    description: str | None = None
    uploader: str | None = None
    uploader_id: str | None = None
    uploader_url: str | None = None
    channel: str | None = None
    channel_id: str | None = None
    upload_date: date | None = None
    timestamp: datetime | None = None  # upload time when the platform gives one (UTC)
    duration_s: float | None = None
    width: int | None = None
    height: int | None = None
    fps: float | None = None
    vcodec: str | None = None
    acodec: str | None = None
    view_count: int | None = None
    like_count: int | None = None
    comment_count: int | None = None
    repost_count: int | None = None
    tags: list[str] = Field(default_factory=list)
    thumbnail_url: str | None = None
    tool: str | None = None  # "yt-dlp 2026.08.19"


def media_kind(mime: str) -> MediaKind | None:
    major = mime.split("/", 1)[0].lower()
    if major in ("video", "image", "audio"):
        return major  # type: ignore[return-value]
    return None


def check_url(url: str) -> None:
    """Reject URLs that point inside the platform's own network (defence in depth; 06 §8).

    Internal services have dot-less Docker names (redis, postgres, api) or private addresses.
    """
    host = (urlsplit(url).hostname or "").strip(".").lower()
    if not host:
        raise InvalidInput("URL has no host")
    try:
        ip = ipaddress.ip_address(host)
    except ValueError:
        if "." not in host or host.endswith((".local", ".internal", ".localhost")):
            raise InvalidInput(f"refusing internal host {host!r}") from None
        return
    if not ip.is_global:
        raise InvalidInput(f"refusing non-public address {host}")


def parse_progress(line: str) -> tuple[int, int | None] | None:
    """`HDPROGRESS <downloaded> <total> <estimate>` → (downloaded, total-or-estimate)."""
    parts = line.strip().split()
    if len(parts) != 4 or parts[0] != PROGRESS_PREFIX:
        return None
    nums: list[int | None] = []
    for p in parts[1:]:
        try:
            nums.append(int(float(p)))
        except ValueError:
            nums.append(None)  # yt-dlp prints "NA" for unknown fields
    downloaded, total, estimate = nums
    if downloaded is None:
        return None
    return downloaded, total or estimate


def pick_media_file(names: list[str]) -> str | None:
    """The finished media file among yt-dlp's outputs, or None if it wrote none."""
    candidates = sorted(
        n
        for n in names
        if n.startswith(f"{MEDIA_STEM}.")
        and not n.endswith(INFO_SUFFIX)
        and not n.endswith(_SCRATCH_SUFFIXES)
    )
    if len(candidates) > 1:
        # Unmerged formats (e.g. media.f137.mp4 + media.f140.m4a): ffmpeg is missing or failed.
        raise ParseError(f"yt-dlp left {len(candidates)} files instead of one: {', '.join(candidates)}")
    return candidates[0] if candidates else None


def scrub_info(info: Any) -> Any:
    """Drop the `cookies` yt-dlp copies into its info JSON, at any depth (06 §7).

    The info JSON is the tool's output, not a source artefact, so removing them keeps a research
    account's session out of evidence without touching any original bytes.
    """
    if isinstance(info, dict):
        return {k: scrub_info(v) for k, v in info.items() if k != "cookies"}  # pyright: ignore[reportUnknownVariableType]
    if isinstance(info, list):
        return [scrub_info(v) for v in info]  # pyright: ignore[reportUnknownVariableType]
    return info


def _str(info: dict[str, Any], *keys: str) -> str | None:
    for k in keys:
        v = info.get(k)
        if isinstance(v, str) and v.strip():
            return v.strip()
    return None


def _int(v: Any) -> int | None:
    if isinstance(v, bool) or not isinstance(v, int | float):
        return None
    return int(v)


def _float(v: Any) -> float | None:
    if isinstance(v, bool) or not isinstance(v, int | float):
        return None
    return float(v)


def _upload_date(v: Any) -> date | None:
    if isinstance(v, str) and re.fullmatch(r"\d{8}", v):
        try:
            return date(int(v[:4]), int(v[4:6]), int(v[6:]))
        except ValueError:
            return None
    return None


def _timestamp(v: Any) -> datetime | None:
    n = _float(v)
    if n is None:
        return None
    try:
        return datetime.fromtimestamp(n, tz=UTC)
    except (OverflowError, OSError, ValueError):
        return None


def item_from_info(
    info: dict[str, Any],
    *,
    media_sha256: str,
    mime: str,
    size: int,
    source_url: str,
    metadata_sha256: str | None,
    tool: str | None,
) -> MediaItem:
    """yt-dlp info JSON (MV-008: uploader, upload date, title, description, …) → MediaItem."""
    kind = media_kind(mime)
    if kind is None:
        raise ParseError(f"yt-dlp downloaded {mime}, not a media file")
    tags = info.get("tags")
    return MediaItem(
        media_sha256=media_sha256,
        mime=mime,
        size=size,
        kind=kind,
        origin="download",
        source_url=source_url,
        webpage_url=_str(info, "webpage_url", "original_url"),
        metadata_sha256=metadata_sha256,
        platform=_str(info, "extractor_key", "extractor"),
        platform_id=_str(info, "id"),
        title=_str(info, "title", "fulltitle"),
        description=_str(info, "description"),
        uploader=_str(info, "uploader", "creator"),
        uploader_id=_str(info, "uploader_id"),
        uploader_url=_str(info, "uploader_url", "channel_url"),
        channel=_str(info, "channel"),
        channel_id=_str(info, "channel_id"),
        upload_date=_upload_date(info.get("upload_date")),
        timestamp=_timestamp(info.get("timestamp")),
        duration_s=_float(info.get("duration")),
        width=_int(info.get("width")),
        height=_int(info.get("height")),
        fps=_float(info.get("fps")),
        vcodec=_str(info, "vcodec"),
        acodec=_str(info, "acodec"),
        view_count=_int(info.get("view_count")),
        like_count=_int(info.get("like_count")),
        comment_count=_int(info.get("comment_count")),
        repost_count=_int(info.get("repost_count")),
        tags=[t for t in tags if isinstance(t, str)] if isinstance(tags, list) else [],  # pyright: ignore[reportUnknownVariableType]
        thumbnail_url=_str(info, "thumbnail"),
        tool=tool,
    )


class Unsupported(AdapterError):
    """No yt-dlp extractor matched: try the URL as a direct image link."""


# Checked in order against the last ERROR line (lower-cased). Patterns from real yt-dlp output in
# fixtures/2026-10-03_ytdlp_errors.json; add a fixture case whenever you add a pattern.
_ERROR_RULES: list[tuple[re.Pattern[str], type[AdapterError]]] = [
    (re.compile(r"unsupported url"), Unsupported),
    (re.compile(r"http error 429|too many requests|rate.?limit"), RateLimited),
    (
        re.compile(
            r"not a bot|captcha|sign in|log(?:ged)?[- ]?in|private video|members[- ]only|"
            r"confirm your age|age[- ]restricted|not available in your country|geo.?restrict|"
            r"http error 40[13]"
        ),
        Blocked,
    ),
    (
        re.compile(
            r"http error 404|http error 410|not found|video unavailable|has been removed|does not exist"
        ),
        InvalidInput,
    ),
    (re.compile(r"larger than max-filesize"), InvalidInput),
    (re.compile(r"unable to extract|unable to parse|no video formats found|jsondecodeerror"), ParseError),
    (
        re.compile(
            r"timed out|unable to download|connection|name resolution|network is unreachable|"
            r"http error 5\d\d|proxy"
        ),
        SourceUnavailable,
    ),
]


def classify_error(stderr: str) -> AdapterError:
    """yt-dlp stderr → a typed adapter error (04 §3 rule 3). Unknown failures are SourceUnavailable."""
    errors = [ln for ln in stderr.splitlines() if ln.startswith("ERROR:")]
    line = errors[-1] if errors else (stderr.strip().splitlines() or ["yt-dlp failed without output"])[-1]
    message = re.sub(r"\s+", " ", line.removeprefix("ERROR:")).strip()[:500]
    lowered = message.lower()
    for pattern, cls in _ERROR_RULES:
        if pattern.search(lowered):
            return cls(message)
    return SourceUnavailable(message)


def no_file_error(stdout: str) -> AdapterError:
    """yt-dlp exited 0 but wrote no media file."""
    for line in stdout.splitlines():
        if "larger than max-filesize" in line:
            return InvalidInput(line.replace("[download]", "").strip()[:500])
    return ParseError("yt-dlp finished without writing a media file")


def redact(text: str, *secrets: str | None) -> str:
    for s in secrets:
        if s:
            text = text.replace(s, "<proxy>")
    return text
