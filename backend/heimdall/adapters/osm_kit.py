"""Shared by the OpenStreetMap service adapters, `geo_overpass` and `geo_nominatim` (MG.5a, GEO-015).
Not an adapter itself.

One HTTP request through `ctx.http` (so through the run's egress route, taking a rate-limit token),
with the answer read up to a size cap, HTTP statuses mapped to typed errors (04 §3 rule 3), and the
wait broken off when the run is cancelled (rule 5), since an Overpass query can take minutes.
"""

from __future__ import annotations

import asyncio
from collections.abc import Mapping

import httpx

from heimdall.adapters.base import RunContext
from heimdall.core.egress import check_public_url
from heimdall.core.errors import Blocked, ParseError, RateLimited, SourceUnavailable, Timeout


def _retry_after(resp: httpx.Response) -> float | None:
    try:
        return float(resp.headers["retry-after"])
    except (KeyError, ValueError):
        return None


async def _fetch(
    ctx: RunContext,
    method: str,
    url: str,
    *,
    label: str,
    params: Mapping[str, str] | None,
    data: Mapping[str, str] | None,
    headers: Mapping[str, str] | None,
    timeout_s: float,
    max_bytes: int,
) -> tuple[int, str, bytes]:
    try:
        async with ctx.http.stream(
            method,
            url,
            params=params,
            data=data,
            headers=dict(headers or {}),
            follow_redirects=False,
            timeout=timeout_s,
        ) as resp:
            if resp.status_code == 429:
                raise RateLimited(f"{label}: HTTP 429", retry_after=_retry_after(resp))
            if resp.status_code in (403, 418):
                raise Blocked(f"{label}: HTTP {resp.status_code}")
            if resp.status_code == 504:  # Overpass: no slot freed in time, or the server is overloaded
                raise SourceUnavailable(f"{label}: HTTP 504 (server busy)")
            if resp.status_code >= 500:
                raise SourceUnavailable(f"{label}: HTTP {resp.status_code}")
            body = bytearray()
            async for chunk in resp.aiter_bytes():
                body += chunk
                if len(body) > max_bytes:
                    raise ParseError(f"{label}: answer bigger than {max_bytes} bytes")
            return resp.status_code, str(resp.url), bytes(body)
    except httpx.TimeoutException as exc:
        raise Timeout(f"{label} timed out") from exc
    except httpx.HTTPError as exc:
        raise SourceUnavailable(f"{label}: {type(exc).__name__}") from exc


async def request(
    ctx: RunContext,
    method: str,
    url: str,
    *,
    label: str,
    params: Mapping[str, str] | None = None,
    data: Mapping[str, str] | None = None,
    headers: Mapping[str, str] | None = None,
    timeout_s: float = 30.0,
    max_bytes: int = 5_000_000,
) -> tuple[int, str, bytes]:
    """(status, final URL, body) of an answer below 500 other than 403/418/429. Redirects are not
    followed: these services answer in place, and a redirect means a misconfigured endpoint."""
    check_public_url(url)
    if ctx.cancelled.is_set():
        raise asyncio.CancelledError
    fetch = asyncio.create_task(
        _fetch(
            ctx,
            method,
            url,
            label=label,
            params=params,
            data=data,
            headers=headers,
            timeout_s=timeout_s,
            max_bytes=max_bytes,
        )
    )
    stop = asyncio.create_task(ctx.cancelled.wait())
    try:
        await asyncio.wait({fetch, stop}, return_when=asyncio.FIRST_COMPLETED)
    except BaseException:  # the run itself was cancelled while waiting
        fetch.cancel()
        raise
    finally:
        stop.cancel()
    if not fetch.done():
        fetch.cancel()
        raise asyncio.CancelledError
    return fetch.result()
