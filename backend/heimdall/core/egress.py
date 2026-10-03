"""Egress routing (06 §2, NFR-009).

Every outbound connection is built here. Adapters get a client from `build_http_client`;
nothing else in the codebase creates an HTTP client for external sources.
Routes that are down fail closed: `SourceUnavailable`, never a direct fallback.
"""

from __future__ import annotations

import asyncio
import os
from dataclasses import dataclass
from urllib.parse import urlsplit

import httpx

from heimdall.core.config import EgressRoute, Settings
from heimdall.core.errors import NotConfigured, SourceUnavailable

DEFAULT_USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
)


@dataclass(frozen=True)
class ResolvedRoute:
    label: str  # recorded on runs; never the exit IP
    proxy: str | None


def route_for(settings: Settings, route_name: str) -> ResolvedRoute:
    route: EgressRoute | None = settings.egress_routes.get(route_name)
    if route is None:
        raise NotConfigured(f"egress route {route_name!r} is not configured")
    return ResolvedRoute(label=route_name, proxy=route.proxy)


async def ensure_route_up(route: ResolvedRoute, timeout_s: float = 3.0) -> None:
    """Check the route's proxy accepts connections. Direct routes are always up."""
    if route.proxy is None:
        return
    parts = urlsplit(route.proxy)
    if not parts.hostname or not parts.port:
        raise NotConfigured(f"egress route {route.label}: proxy URL needs host and port")
    try:
        _reader, writer = await asyncio.wait_for(
            asyncio.open_connection(parts.hostname, parts.port), timeout=timeout_s
        )
    except (OSError, TimeoutError) as exc:
        raise SourceUnavailable(f"egress route {route.label} down") from exc
    writer.close()
    await writer.wait_closed()


def build_http_client(
    route: ResolvedRoute,
    *,
    timeout_s: float = 30.0,
    user_agent: str = DEFAULT_USER_AGENT,
    event_hooks: dict[str, list[object]] | None = None,
) -> httpx.AsyncClient:
    return httpx.AsyncClient(
        proxy=route.proxy,
        timeout=httpx.Timeout(timeout_s),
        headers={"User-Agent": user_agent},
        follow_redirects=True,
        trust_env=False,  # only the configured route, never ambient proxy env vars
        event_hooks=event_hooks or {},  # pyright: ignore[reportArgumentType]
    )


def tool_env(route: ResolvedRoute, *, home: str, extra: dict[str, str] | None = None) -> dict[str, str]:
    """The complete environment for a bundled CLI tool's subprocess (04 §6).

    Built from scratch rather than inherited, so the worker's secrets never reach the tool, and
    the route's proxy is the only one it sees. Tools that take a proxy flag get it as well.
    """
    env = {
        "PATH": os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin"),
        "HOME": home,
        "LANG": "C.UTF-8",
        "LC_ALL": "C.UTF-8",
        "PYTHONUNBUFFERED": "1",
        "NO_COLOR": "1",
    }
    for name in ("SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE"):  # CA paths, not secrets
        if name in os.environ:
            env[name] = os.environ[name]
    if route.proxy is not None:
        for name in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
            env[name] = env[name.lower()] = route.proxy
    return {**env, **(extra or {})}
