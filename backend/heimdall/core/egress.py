"""Egress routing (06 §2, NFR-009).

Every outbound connection is built here. Adapters get a client from `build_http_client`;
nothing else in the codebase creates an HTTP client for external sources.
Routes that are down fail closed: `SourceUnavailable`, never a direct fallback.
"""

from __future__ import annotations

import asyncio
import ipaddress
import os
from dataclasses import dataclass
from urllib.parse import urlsplit

import httpx
import httpx2

from heimdall.core.config import BrowserSettings, EgressRoute, Settings
from heimdall.core.errors import InvalidInput, NotConfigured, SourceUnavailable

DEFAULT_USER_AGENT = (
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
)


@dataclass(frozen=True)
class ResolvedRoute:
    label: str  # recorded on runs; never the exit IP
    proxy: str | None
    locale: str | None = None
    timezone: str | None = None


def route_for(settings: Settings, route_name: str) -> ResolvedRoute:
    route: EgressRoute | None = settings.egress_routes.get(route_name)
    if route is None:
        raise NotConfigured(f"egress route {route_name!r} is not configured")
    return ResolvedRoute(label=route_name, proxy=route.proxy, locale=route.locale, timezone=route.timezone)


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


def check_public_url(url: str) -> None:
    """Reject URLs that point inside the platform's own network, before any request (06 §8).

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


def build_sdk_http_client(route: ResolvedRoute, *, timeout_s: float = 300.0) -> httpx2.AsyncClient:
    """Client for vendor SDKs that take their own `httpx2` client (the Anthropic SDK, ADR-0010).

    Same rules as `build_http_client`: only the route's proxy, never ambient proxy env vars.
    """
    return httpx2.AsyncClient(
        proxy=route.proxy,
        timeout=httpx2.Timeout(timeout_s, connect=15.0),
        follow_redirects=False,
        trust_env=False,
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


# Chromium flags for every browser context (06 §2, §8). WebRTC may only use the proxied path, so it
# can't reveal the host's addresses; Chromium doesn't announce automation (`navigator.webdriver`),
# which Bing and Google refuse (ADR-0014); the rest keeps Chromium from phoning home outside the route.
BROWSER_ARGS = (
    "--disable-blink-features=AutomationControlled",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-domain-reliability",
    "--disable-sync",
    "--no-default-browser-check",
    "--no-first-run",
    "--metrics-recording-only",
)


def browser_launch_options(route: ResolvedRoute, browser: BrowserSettings) -> dict[str, object]:
    """Keyword arguments for Playwright's `launch_persistent_context` on this route (04 §5.1).

    Proxied routes resolve DNS at the exit: Chromium does that for HTTP proxies (CONNECT) and for
    SOCKS5. Chromium can't authenticate to a SOCKS proxy, so such a route is refused rather than
    used without its credentials.
    """
    options: dict[str, object] = {
        "headless": browser.headless,
        "chromium_sandbox": browser.sandbox,
        "args": list(BROWSER_ARGS),
        "locale": route.locale or browser.locale,
        "timezone_id": route.timezone or browser.timezone,
        "viewport": {"width": browser.viewport_width, "height": browser.viewport_height},
        "accept_downloads": False,
        "timeout": 30_000,  # ms to launch; a browser that won't start fails the run, not the worker
        "service_workers": "block",
    }
    if route.proxy is not None:
        options["proxy"] = _playwright_proxy(route)
    return options


def _playwright_proxy(route: ResolvedRoute) -> dict[str, str]:
    parts = urlsplit(route.proxy or "")
    scheme = {"socks5h": "socks5", "socks5": "socks5", "http": "http", "https": "https"}.get(parts.scheme)
    if scheme is None or not parts.hostname or not parts.port:
        raise NotConfigured(f"egress route {route.label}: unsupported proxy for browsers")
    proxy = {"server": f"{scheme}://{parts.hostname}:{parts.port}", "bypass": ""}
    if parts.username:
        if scheme == "socks5":
            raise NotConfigured(f"egress route {route.label}: browsers can't use SOCKS proxy credentials")
        proxy["username"] = parts.username
        proxy["password"] = parts.password or ""
    return proxy
