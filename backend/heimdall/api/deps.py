"""Request dependencies: state, DB sessions, the signed-in operator and CSRF (06 §5)."""

from __future__ import annotations

import secrets
from collections.abc import AsyncGenerator
from datetime import timedelta
from typing import Annotated

from fastapi import Depends, Request
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.api.problems import Problem
from heimdall.api.state import AppState
from heimdall.auth.service import CurrentOperator, resolve_session

SESSION_COOKIE = "heimdall_session"
CSRF_COOKIE = "heimdall_csrf"
CSRF_HEADER = "X-CSRF-Token"
SAFE_METHODS = frozenset({"GET", "HEAD", "OPTIONS"})


def get_state(request: Request) -> AppState:
    state: AppState = request.app.state.heimdall
    return state


State = Annotated[AppState, Depends(get_state)]


async def get_session(state: State) -> AsyncGenerator[AsyncSession]:
    """One transaction per request: committed on success, rolled back on any error."""
    async with state.db.session() as session, session.begin():
        yield session


# scope="function": commit before the response is sent, so a client never reads stale data after a write.
DbSession = Annotated[AsyncSession, Depends(get_session, scope="function")]


async def current_operator(request: Request, state: State) -> CurrentOperator:
    token = request.cookies.get(SESSION_COOKIE)
    if not token:
        raise Problem(401, "sign in to continue")
    async with state.db.session() as s, s.begin():
        op = await resolve_session(s, token, idle=timedelta(hours=state.settings.auth.session_idle_hours))
    if op is None:
        raise Problem(401, "your session has ended; sign in again")
    if request.method not in SAFE_METHODS:
        sent = request.headers.get(CSRF_HEADER, "")
        if not secrets.compare_digest(sent, op.csrf_token):
            raise Problem(403, f"missing or wrong {CSRF_HEADER} header")
    return op


Operator = Annotated[CurrentOperator, Depends(current_operator)]
RequireOperator = Depends(current_operator)
