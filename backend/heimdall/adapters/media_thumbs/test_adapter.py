"""media_thumbs (M1.9, MV-004, 06 §5): result thumbnails captured as evidence with their pHash."""

from __future__ import annotations

import io

import httpx
import pytest
from PIL import Image

from heimdall.adapters.media_thumbs import ADAPTER
from heimdall.adapters.media_thumbs.adapter import Thumbnail, ThumbsInput
from heimdall.adapters.testing import FakeContext
from heimdall.core.errors import RateLimited, SourceUnavailable
from heimdall.core.imaging import phash

CDN = "https://avatars.example-cdn.net"


def png(color: tuple[int, int, int] = (200, 30, 30), size: tuple[int, int] = (64, 48)) -> bytes:
    img = Image.new("RGB", size, color)
    for x in range(size[0] // 2):
        for y in range(size[1]):
            img.putpixel((x, y), (10, 10, 10))
    out = io.BytesIO()
    img.save(out, format="PNG")
    return out.getvalue()


def ctx_with(handler: httpx.MockTransport) -> FakeContext:
    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=handler))


async def test_mv004_thumbnails_are_captured_with_their_phash() -> None:
    image = png()

    def handler(request: httpx.Request) -> httpx.Response:
        assert request.url.host == "avatars.example-cdn.net"
        return httpx.Response(200, content=image, headers={"Content-Type": "image/png"})

    ctx = ctx_with(httpx.MockTransport(handler))
    inp = ThumbsInput.model_validate({"urls": [f"{CDN}/i?id=1", f"{CDN}/i?id=2", f"{CDN}/i?id=1"]})
    summary = await ADAPTER.run(ctx, inp)

    assert summary.results == 2  # the repeated URL is fetched once
    assert [c["source_url"] for c in ctx.captures] == [f"{CDN}/i?id=1", f"{CDN}/i?id=2"]
    assert all(c["origin"] == "download" for c in ctx.captures)
    first = ctx.results[0]
    assert isinstance(first, Thumbnail)
    assert first.phash == phash(image)
    assert (first.width, first.height) == (64, 48)


async def test_failed_and_non_image_thumbnails_are_skipped() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.path == "/gone":
            return httpx.Response(404)
        if request.url.path == "/html":
            return httpx.Response(200, content=b"<html>nope</html>")
        if request.url.path == "/big":
            return httpx.Response(200, content=b"\0" * 3_000_000)
        return httpx.Response(200, content=png())

    ctx = ctx_with(httpx.MockTransport(handler))
    urls = [f"{CDN}/gone", f"{CDN}/html", f"{CDN}/big", f"{CDN}/ok"]
    summary = await ADAPTER.run(ctx, ThumbsInput.model_validate({"urls": urls}))
    assert summary.results == 1
    assert summary.message == "1 of 4 thumbnails fetched"
    assert [c["source_url"] for c in ctx.captures] == [f"{CDN}/ok"]


async def test_redirects_are_followed_but_never_to_internal_hosts() -> None:
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(str(request.url))
        if request.url.path == "/moved":
            return httpx.Response(302, headers={"Location": "/final"})
        if request.url.path == "/sneaky":
            return httpx.Response(302, headers={"Location": "http://redis:6379/"})
        return httpx.Response(200, content=png())

    ctx = ctx_with(httpx.MockTransport(handler))
    summary = await ADAPTER.run(ctx, ThumbsInput.model_validate({"urls": [f"{CDN}/moved", f"{CDN}/sneaky"]}))
    assert summary.results == 1
    assert ctx.captures[0]["source_url"] == f"{CDN}/moved"  # recorded as the engine listed it
    assert "http://redis:6379/" not in seen


async def test_internal_urls_are_refused_before_any_request() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        raise AssertionError(f"requested {request.url}")

    ctx = ctx_with(httpx.MockTransport(handler))
    inp = ThumbsInput.model_validate({"urls": ["http://127.0.0.1/x.png", "http://api:8000/x"]})
    summary = await ADAPTER.run(ctx, inp)
    assert summary.results == 0


async def test_cdn_down_for_every_thumbnail_is_unavailable_and_429_is_rate_limited() -> None:
    def down(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused", request=request)

    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(
            ctx_with(httpx.MockTransport(down)), ThumbsInput.model_validate({"urls": [f"{CDN}/a"]})
        )

    def limited(request: httpx.Request) -> httpx.Response:
        return httpx.Response(429)

    with pytest.raises(RateLimited):
        await ADAPTER.run(
            ctx_with(httpx.MockTransport(limited)), ThumbsInput.model_validate({"urls": [f"{CDN}/a"]})
        )


async def test_core005_cancelled_run_stops_cleanly() -> None:
    ctx = ctx_with(httpx.MockTransport(lambda r: httpx.Response(200, content=png())))
    ctx.cancelled.set()
    summary = await ADAPTER.run(ctx, ThumbsInput.model_validate({"urls": [f"{CDN}/a"]}))
    assert summary.results == 0 and ctx.captures == []


# ---- canary (08 §5): a public image over the default route; run with the live canaries ----


@pytest.mark.live
async def test_canary() -> None:
    """A Wikimedia Commons thumbnail stands in for an engine's CDN: one fetch, one hashed image."""
    async with httpx.AsyncClient(timeout=30, headers={"User-Agent": "Mozilla/5.0"}) as client:
        ctx = FakeContext(ADAPTER, http=client)
        url = (
            "https://upload.wikimedia.org/wikipedia/commons/thumb/a/a8/Tour_Eiffel_Wikimedia_Commons.jpg/"
            "120px-Tour_Eiffel_Wikimedia_Commons.jpg"
        )
        summary = await ADAPTER.run(ctx, ThumbsInput.model_validate({"urls": [url]}))
    assert summary.results == 1
    result = ctx.results[0]
    assert isinstance(result, Thumbnail) and result.phash
