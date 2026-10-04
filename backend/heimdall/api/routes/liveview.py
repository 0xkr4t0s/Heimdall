"""Live view for browser challenge hand-off (UI-003, ADR-0013).

`POST /api/runs/{run_id}/handoff` issues a one-time token for a run that is waiting for the
operator. The UI then opens `WS /api/runs/{run_id}/live-view?token=...`, which the API relays to the
browser worker's VNC server on the internal network. The WebSocket needs the session cookie, a
same-origin `Origin` header and the unused token; nothing is published on the host for it.
"""

from __future__ import annotations

import asyncio
import contextlib
from datetime import timedelta
from urllib.parse import urlsplit

from fastapi import APIRouter, WebSocket
from pydantic import BaseModel
from starlette.websockets import WebSocketDisconnect, WebSocketState

from heimdall.api.deps import SESSION_COOKIE, Operator, State
from heimdall.api.problems import Problem
from heimdall.audit.service import append as audit
from heimdall.auth.service import resolve_session
from heimdall.browser import liveview
from heimdall.core.logging import get_logger
from heimdall.jobs.models import AdapterRun, Job

router = APIRouter(tags=["jobs"])
log = get_logger(module="api.liveview")

# Close codes in the 4000-4999 range are application-defined (RFC 6455 §7.4.2).
CLOSE_UNAUTHORIZED = 4401
CLOSE_FORBIDDEN = 4403
CLOSE_GONE = 4410
CHUNK = 64 * 1024


class HandoffOut(BaseModel):
    run_id: str
    ws_path: str  # relative WebSocket URL, valid once, for `expires_in_s`
    expires_in_s: int
    profile: str  # "<source_key>/<n>"


@router.post("/runs/{run_id}/handoff", response_model=HandoffOut)
async def start_handoff(run_id: str, state: State, op: Operator) -> HandoffOut:
    """A one-time live-view link for a run waiting for you after a browser challenge (UI-003)."""
    async with state.db.session() as s, s.begin():
        run = await s.get(AdapterRun, run_id)
        if run is None:
            raise Problem(404, "run not found")
        if run.status != "needs_human":
            raise Problem(409, f"run is {run.status}, not waiting for you")
        address = await liveview.lookup(state.redis, run_id)
        if address is None:
            raise Problem(409, "this run's browser isn't available for a live view")
        job = await s.get(Job, run.job_id)
        assert job is not None
        await audit(
            s,
            actor="operator",
            action="run.handoff",
            case_id=job.case_id,
            subject_type="run",
            subject_id=run_id,
            details={"profile": address.profile},
        )
    token = await liveview.issue_token(state.redis, run_id)
    log.info("liveview.token_issued", run_id=run_id, operator=op.username)
    return HandoffOut(
        run_id=run_id,
        ws_path=f"/api/runs/{run_id}/live-view?token={token}",
        expires_in_s=liveview.TOKEN_TTL_S,
        profile=address.profile,
    )


def _same_origin(ws: WebSocket) -> bool:
    """Browsers always send Origin on WebSocket requests; it must name this host (CSWSH defence)."""
    origin = ws.headers.get("origin")
    host = ws.headers.get("host")
    return bool(origin and host and urlsplit(origin).netloc == host)


@router.websocket("/runs/{run_id}/live-view")
async def live_view(ws: WebSocket, run_id: str, token: str = "") -> None:
    state = ws.app.state.heimdall
    if not _same_origin(ws):
        await ws.close(code=CLOSE_FORBIDDEN)
        return
    session_token = ws.cookies.get(SESSION_COOKIE)
    if not session_token:
        await ws.close(code=CLOSE_UNAUTHORIZED)
        return
    async with state.db.session() as s, s.begin():
        op = await resolve_session(
            s, session_token, idle=timedelta(hours=state.settings.auth.session_idle_hours)
        )
    if op is None:
        await ws.close(code=CLOSE_UNAUTHORIZED)
        return
    if await liveview.redeem_token(state.redis, token) != run_id:
        await ws.close(code=CLOSE_FORBIDDEN)
        return
    address = await liveview.lookup(state.redis, run_id)
    if address is None:
        await ws.close(code=CLOSE_GONE)
        return
    try:
        reader, writer = await asyncio.wait_for(asyncio.open_connection(address.host, address.port), 5)
    except (OSError, TimeoutError):
        log.warning("liveview.unreachable", run_id=run_id, profile=address.profile)
        await ws.close(code=CLOSE_GONE)
        return
    # noVNC asks for the "binary" subprotocol; answer with it so the browser accepts the socket.
    subprotocol = "binary" if "binary" in ws.scope.get("subprotocols", []) else None
    await ws.accept(subprotocol=subprotocol)
    log.info("liveview.connected", run_id=run_id, operator=op.username, profile=address.profile)
    try:
        await _relay(ws, reader, writer)
    finally:
        writer.close()
        with contextlib.suppress(OSError):
            await writer.wait_closed()
        if ws.client_state != WebSocketState.DISCONNECTED:
            with contextlib.suppress(RuntimeError):
                await ws.close()
        log.info("liveview.closed", run_id=run_id)


async def _relay(ws: WebSocket, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    """Bytes both ways until either side closes."""

    async def browser_to_vnc() -> None:
        with contextlib.suppress(WebSocketDisconnect):
            while True:
                message = await ws.receive()
                if message["type"] == "websocket.disconnect":
                    return
                data = message.get("bytes") or (message.get("text") or "").encode()
                writer.write(data)
                await writer.drain()

    async def vnc_to_browser() -> None:
        while data := await reader.read(CHUNK):
            await ws.send_bytes(data)

    tasks = {asyncio.create_task(browser_to_vnc()), asyncio.create_task(vnc_to_browser())}
    _done, pending = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    for task in pending:
        task.cancel()
    for task in tasks:
        with contextlib.suppress(asyncio.CancelledError, OSError, WebSocketDisconnect, RuntimeError):
            await task
