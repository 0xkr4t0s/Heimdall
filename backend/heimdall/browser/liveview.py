"""Live view of a browser run for challenge hand-off (UI-003, ADR-0013).

The browser worker shows its Chromium on an Xvfb display that x11vnc serves on the internal Docker
network. While a run has a browser, the worker records where that VNC server is
(`liveview:run:<run_id>`). The API issues one-time tokens (60 s, single use) and relays an
authenticated WebSocket from the operator's browser to that address. Nothing is published on the host.
"""

from __future__ import annotations

import json
import secrets
import socket
from dataclasses import dataclass

from redis.asyncio import Redis

TOKEN_TTL_S = 60


@dataclass(frozen=True)
class LiveViewAddress:
    host: str
    port: int
    profile: str


def _run_key(run_id: str) -> str:
    return f"liveview:run:{run_id}"


def _token_key(token: str) -> str:
    return f"liveview:token:{token}"


def own_host() -> str:
    """This container's address on the Docker network, which the API can connect to. Outside a
    container (development, tests) the hostname may not resolve; loopback is right there."""
    try:
        return socket.gethostbyname(socket.gethostname())
    except OSError:
        return "127.0.0.1"


async def register(redis: Redis, run_id: str, address: LiveViewAddress, *, ttl_s: float) -> None:
    value = json.dumps({"host": address.host, "port": address.port, "profile": address.profile})
    await redis.set(_run_key(run_id), value, ex=max(1, int(ttl_s)))


async def forget(redis: Redis, run_id: str) -> None:
    await redis.delete(_run_key(run_id))


async def lookup(redis: Redis, run_id: str) -> LiveViewAddress | None:
    raw = await redis.get(_run_key(run_id))
    if raw is None:
        return None
    data = json.loads(raw)
    return LiveViewAddress(host=str(data["host"]), port=int(data["port"]), profile=str(data["profile"]))


async def issue_token(redis: Redis, run_id: str) -> str:
    token = secrets.token_urlsafe(32)
    await redis.set(_token_key(token), run_id, ex=TOKEN_TTL_S)
    return token


async def redeem_token(redis: Redis, token: str) -> str | None:
    """The run the token was issued for, once; the token is gone afterwards."""
    if not token or len(token) > 128:
        return None
    raw = await redis.getdel(_token_key(token))
    if raw is None:
        return None
    return raw.decode() if isinstance(raw, bytes) else str(raw)
