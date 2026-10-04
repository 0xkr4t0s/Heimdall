"""Live view for challenge hand-off (UI-003, ADR-0013): one-time tokens and the authenticated
WebSocket relay to the browser worker's VNC server. A TCP echo server stands in for x11vnc, and the
API runs under uvicorn on 127.0.0.1 so the WebSocket is real.
"""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import AsyncIterator
from dataclasses import dataclass
from typing import Any

import httpx
import pyotp
import pytest
import uvicorn
import websockets
from redis.asyncio import Redis
from sqlalchemy import select
from websockets.exceptions import InvalidStatus

from heimdall.adapters.registry import Registry
from heimdall.api.app import create_app
from heimdall.audit.models import AuditLog
from heimdall.auth.service import create_operator
from heimdall.browser import liveview
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.ids import new_id
from heimdall.jobs.models import AdapterRun, Job
from tests.integration.helpers import make_case

PASSWORD = "correct horse battery staple"


@dataclass
class Live:
    base: str  # http://127.0.0.1:<port>
    client: httpx.AsyncClient
    csrf: str
    session: str
    db: Database
    redis: Redis
    vnc_port: int

    @property
    def origin(self) -> str:
        return self.base

    def ws_url(self, path: str) -> str:
        return "ws" + self.base.removeprefix("http") + path

    async def handoff(self, run_id: str) -> httpx.Response:
        return await self.client.post(f"/api/runs/{run_id}/handoff", headers={"X-CSRF-Token": self.csrf})

    def connect(self, path: str, *, origin: str | None = None, cookie: bool = True) -> Any:
        headers = {"Cookie": f"heimdall_session={self.session}"} if cookie else {}
        return websockets.connect(
            self.ws_url(path),
            origin=origin or self.origin,  # pyright: ignore[reportArgumentType]
            additional_headers=headers,
            subprotocols=["binary"],  # pyright: ignore[reportArgumentType]
            open_timeout=5,
        )


async def _echo(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    with contextlib.suppress(OSError):
        while data := await reader.read(4096):
            writer.write(data)
            await writer.drain()
    writer.close()


@pytest.fixture
async def live(settings: Settings, db: Database, redis: Redis) -> AsyncIterator[Live]:
    async with db.session() as s, s.begin():
        new = await create_operator(s, username="operator", password=PASSWORD)
    vnc = await asyncio.start_server(_echo, "127.0.0.1", 0)
    app = create_app(settings, registry=Registry([], environ={}))
    async with app.router.lifespan_context(app):
        server = uvicorn.Server(
            uvicorn.Config(app, host="127.0.0.1", port=0, lifespan="off", log_level="warning")
        )
        task = asyncio.create_task(server.serve())
        while not server.started:
            await asyncio.sleep(0.02)
        port = server.servers[0].sockets[0].getsockname()[1]
        base = f"http://127.0.0.1:{port}"
        async with httpx.AsyncClient(base_url=base) as client:
            r = await client.post(
                "/api/auth/login",
                json={
                    "username": "operator",
                    "password": PASSWORD,
                    "totp": pyotp.TOTP(new.totp_secret).now(),
                },
            )
            assert r.status_code == 200
            yield Live(
                base=base,
                client=client,
                csrf=r.json()["csrf_token"],
                session=client.cookies["heimdall_session"],
                db=db,
                redis=redis,
                vnc_port=vnc.sockets[0].getsockname()[1],
            )
        server.should_exit = True
        await task
    vnc.close()
    await vnc.wait_closed()


async def waiting_run(live: Live, *, status: str = "needs_human", register: bool = True) -> str:
    case_id = await make_case(live.db)
    job = Job(id=new_id(), case_id=case_id, input={})
    run = AdapterRun(
        id=new_id(),
        job_id=job.id,
        adapter="revimg_test",
        adapter_version="1",
        config_hash="x" * 64,
        input={},
        status=status,
        queue="browser",
    )
    async with live.db.session() as s, s.begin():
        s.add(job)
        await s.flush()
        s.add(run)
    if register:
        address = liveview.LiveViewAddress("127.0.0.1", live.vnc_port, "test/0")
        await liveview.register(live.redis, run.id, address, ttl_s=60)
    return run.id


async def test_ui003_handoff_relays_the_browser_session(live: Live) -> None:
    run_id = await waiting_run(live)
    r = await live.handoff(run_id)
    assert r.status_code == 200, r.text
    body = r.json()
    assert body["profile"] == "test/0" and body["expires_in_s"] == 60
    async with live.connect(body["ws_path"]) as ws:
        assert ws.subprotocol == "binary"
        await ws.send(b"RFB 003.008\n")
        assert await asyncio.wait_for(ws.recv(), 5) == b"RFB 003.008\n"
    async with live.db.session() as s:
        actions = (await s.scalars(select(AuditLog.action).where(AuditLog.subject_id == run_id))).all()
    assert "run.handoff" in actions


async def test_handoff_token_works_once(live: Live) -> None:
    run_id = await waiting_run(live)
    path = (await live.handoff(run_id)).json()["ws_path"]
    async with live.connect(path):
        pass
    with pytest.raises(InvalidStatus):
        async with live.connect(path):
            pass


async def test_live_view_needs_session_same_origin_and_the_runs_token(live: Live) -> None:
    run_id = await waiting_run(live)
    other = await waiting_run(live)
    for kwargs, path in [
        ({"cookie": False}, (await live.handoff(run_id)).json()["ws_path"]),
        ({"origin": "http://evil.example"}, (await live.handoff(run_id)).json()["ws_path"]),
        ({}, (await live.handoff(other)).json()["ws_path"].replace(other, run_id)),  # another run's token
        ({}, f"/api/runs/{run_id}/live-view?token=made-up"),
    ]:
        with pytest.raises(InvalidStatus):
            async with live.connect(path, **kwargs):
                pass


async def test_handoff_only_for_runs_waiting_with_a_live_browser(live: Live) -> None:
    running = await waiting_run(live, status="running")
    assert (await live.handoff(running)).status_code == 409
    no_browser = await waiting_run(live, register=False)
    r = await live.handoff(no_browser)
    assert r.status_code == 409 and "isn't available" in r.json()["detail"]
    assert (await live.handoff("01NOSUCHRUN0000000000000000")).status_code == 404


async def test_handoff_needs_csrf(live: Live) -> None:
    run_id = await waiting_run(live)
    assert (await live.client.post(f"/api/runs/{run_id}/handoff")).status_code == 403
