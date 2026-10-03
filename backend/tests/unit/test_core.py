from __future__ import annotations

import asyncio
import io
import json

import pytest
import structlog
from pydantic import SecretStr

from heimdall.core.canonical import canonical_json
from heimdall.core.config import Settings
from heimdall.core.egress import ResolvedRoute, build_http_client, ensure_route_up, route_for
from heimdall.core.errors import ERROR_CLASSES, Blocked, NotConfigured, RateLimited, SourceUnavailable
from heimdall.core.logging import REDACTED, configure_logging


def test_egress_routes_from_env(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("HEIMDALL_EGRESS__ROUTES", '{"direct":{}, "tor":{"proxy":"socks5h://tor:9050"}}')
    settings = Settings()
    assert route_for(settings, "tor") == ResolvedRoute(label="tor", proxy="socks5h://tor:9050")
    assert route_for(settings, "direct").proxy is None


def test_unknown_route_is_not_configured() -> None:
    with pytest.raises(NotConfigured):
        route_for(Settings(), "vpn")


async def test_nfr009_route_down_fails_closed() -> None:
    # Port 9 on localhost is closed: the route is down, so the adapter must not run at all.
    with pytest.raises(SourceUnavailable, match="egress route vpn down"):
        await ensure_route_up(ResolvedRoute("vpn", "socks5://127.0.0.1:9"))


async def test_nfr009_client_sends_traffic_only_to_the_route_proxy() -> None:
    # A fake proxy on localhost records connections and hangs up. The request must go to it; a direct
    # connection to example.com would be blocked by pytest-socket (SocketBlockedError) instead.
    connections: list[str] = []

    async def handle(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        connections.append("proxy")
        writer.close()

    server = await asyncio.start_server(handle, "127.0.0.1", 0)
    port = server.sockets[0].getsockname()[1]
    try:
        async with build_http_client(ResolvedRoute("vpn", f"socks5://127.0.0.1:{port}")) as client:
            with pytest.raises(Exception) as exc_info:  # noqa: PT011 (any failure; the check is where it connected)
                await client.get("https://example.com/")
    finally:
        server.close()
        await server.wait_closed()
    assert connections == ["proxy"]
    chain = [exc_info.value, *_causes(exc_info.value)]
    assert not any(type(e).__name__ == "SocketBlockedError" for e in chain)


def _causes(exc: BaseException) -> list[BaseException]:
    out: list[BaseException] = []
    while exc.__cause__ or exc.__context__:
        exc = exc.__cause__ or exc.__context__  # type: ignore[assignment]
        out.append(exc)
    return out


async def test_direct_route_is_always_up() -> None:
    await ensure_route_up(ResolvedRoute("direct", None))


def test_retry_policy_by_error_class() -> None:
    assert RateLimited.retryable and not Blocked.retryable
    assert set(ERROR_CLASSES) >= {
        "InvalidInput",
        "RateLimited",
        "ChallengeRequired",
        "Blocked",
        "SourceUnavailable",
        "ParseError",
        "Timeout",
        "NotConfigured",
    }


def test_nfr008_logging_never_prints_secrets() -> None:
    buf = io.StringIO()
    configure_logging("INFO", json=True)
    structlog.configure(logger_factory=structlog.PrintLoggerFactory(file=buf))
    settings = Settings(redis_url=SecretStr("redis://:hunter2@redis:6379/0"))
    structlog.get_logger().info(
        "startup", settings=settings.model_dump(), api_key="abc123", nested={"password": "pw"}
    )
    line = buf.getvalue()
    assert "hunter2" not in line and "abc123" not in line and '"pw"' not in line
    record = json.loads(line)
    assert record["api_key"] == REDACTED
    assert record["settings"]["redis_url"] == REDACTED


def test_canonical_json_is_stable() -> None:
    assert canonical_json({"b": 1, "a": [2, {"d": 3, "c": 4}]}) == '{"a":[2,{"c":4,"d":3}],"b":1}'


def test_module_level_loggers_follow_later_configuration() -> None:
    from heimdall.core.logging import get_logger

    early = get_logger(module="early")  # created before configure, as module-level loggers are
    buf = io.StringIO()
    configure_logging("INFO", json=True)
    structlog.configure(logger_factory=structlog.PrintLoggerFactory(file=buf))
    early.info("hello")
    assert json.loads(buf.getvalue())["module"] == "early"
