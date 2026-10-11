"""media_thumbs (M1.9, MV-004, 06 §5): reverse-search result thumbnails, fetched into the case.

Fusion merges result groups whose thumbnails look alike (pHash), and the UI shows thumbnails without
hot-linking the engines' CDNs: `GET /api/thumbs` serves the copies this adapter captured. Each
thumbnail is an evidence item (`origin` download, `source_url` the thumbnail URL) and gets its pHash
at capture like every image. The job runner adds a run of this adapter to a search job for each engine
run whose hits have thumbnails that the case doesn't have yet.

One thumbnail that can't be fetched or isn't an image is skipped, not fatal; the run fails only when
none could be fetched for a reason worth retrying (the CDN or the route is down).
"""

from __future__ import annotations

import io
from urllib.parse import urljoin

import httpx
from PIL import Image
from pydantic import BaseModel, Field, HttpUrl

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.core.egress import check_public_url
from heimdall.core.errors import InvalidInput, RateLimited, SourceUnavailable

ACCEPTED = {
    "JPEG": "image/jpeg",
    "PNG": "image/png",
    "WEBP": "image/webp",
    "GIF": "image/gif",
    "BMP": "image/bmp",
}


class ThumbsInput(BaseModel):
    urls: list[HttpUrl] = Field(min_length=1, max_length=200, title="Thumbnail URLs")


class Thumbnail(BaseModel):
    url: str  # as the engine listed it
    sha256: str
    phash: str | None
    width: int
    height: int


class Skip(Exception):
    """This thumbnail is left out; `retryable` when trying again later might work."""

    def __init__(self, reason: str, *, retryable: bool = False) -> None:
        super().__init__(reason)
        self.retryable = retryable


def image_kind(raw: bytes, *, max_pixels: int) -> tuple[str, int, int]:
    """(mime, width, height) of a thumbnail Pillow can read; Skip for anything else."""
    try:
        with Image.open(io.BytesIO(raw)) as img:
            if img.format not in ACCEPTED:
                raise Skip(f"not a supported image ({img.format})")
            if img.width * img.height > max_pixels:  # before decoding (decompression bombs)
                raise Skip(f"{img.width}x{img.height} is too big for a thumbnail")
            img.load()
            return ACCEPTED[img.format], img.width, img.height
    except (Image.DecompressionBombError, OSError, SyntaxError, ValueError) as exc:
        raise Skip(f"not an image: {exc}") from exc


class MediaThumbs(Adapter):
    meta = load_meta(__file__)
    Input = ThumbsInput
    Result = Thumbnail

    async def run(self, ctx: RunContext, inp: ThumbsInput) -> RunSummary:
        urls = list(dict.fromkeys(str(u) for u in inp.urls))
        fetched = 0
        skipped: list[str] = []
        retryable = 0
        for i, url in enumerate(urls):
            if ctx.cancelled.is_set():
                break
            try:
                raw = await self._get(ctx, url)
                mime, width, height = image_kind(raw, max_pixels=int(ctx.config["max_pixels"]))
            except Skip as exc:
                skipped.append(url)
                retryable += exc.retryable
                ctx.log.info("thumb.skipped", url=url, reason=str(exc))
                continue
            ref = await ctx.capture(raw, mime=mime, source_url=url, origin="download")
            await ctx.result(
                Thumbnail(url=url, sha256=ref.sha256, phash=ref.phash, width=width, height=height)
            )
            fetched += 1
            await ctx.progress(100 * (i + 1) / len(urls), f"{fetched} of {len(urls)} thumbnails")
        if fetched == 0 and urls and retryable == len(urls):
            raise SourceUnavailable(f"none of {len(urls)} thumbnails could be fetched")
        message = f"{fetched} of {len(urls)} thumbnails fetched"
        return RunSummary(message=message, results=fetched, evidence=fetched)

    async def _get(self, ctx: RunContext, url: str) -> bytes:
        """GET with redirects followed by hand, so every hop is checked against internal hosts (06 §8)."""
        max_bytes = int(ctx.config["max_bytes"])
        for _ in range(int(ctx.config["max_redirects"]) + 1):
            try:
                check_public_url(url)
            except InvalidInput as exc:
                raise Skip(str(exc)) from exc
            try:
                async with ctx.http.stream("GET", url, follow_redirects=False, timeout=20) as resp:
                    if resp.is_redirect and "location" in resp.headers:
                        url = urljoin(url, resp.headers["location"])
                        continue
                    if resp.status_code == 429:
                        raise RateLimited("thumbnail CDN: HTTP 429")
                    if resp.status_code >= 500:
                        raise Skip(f"HTTP {resp.status_code}", retryable=True)
                    if resp.status_code != 200:
                        raise Skip(f"HTTP {resp.status_code}")
                    body = bytearray()
                    async for chunk in resp.aiter_bytes():
                        body += chunk
                        if len(body) > max_bytes:
                            raise Skip(f"bigger than {max_bytes} bytes")
                    return bytes(body)
            except httpx.HTTPError as exc:
                raise Skip(f"{type(exc).__name__}", retryable=True) from exc
        raise Skip("too many redirects")
