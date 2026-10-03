from __future__ import annotations

from datetime import timedelta

from fastapi import APIRouter, Request, Response
from pydantic import BaseModel, Field

from heimdall.api.deps import CSRF_COOKIE, SESSION_COOKIE, Operator, State
from heimdall.api.problems import Problem
from heimdall.auth import service as auth

router = APIRouter(prefix="/auth", tags=["auth"])


class LoginIn(BaseModel):
    username: str = Field(min_length=1, max_length=80)
    password: str = Field(min_length=1, max_length=1024)
    totp: str = Field(min_length=6, max_length=8)


class Me(BaseModel):
    id: str
    username: str
    csrf_token: str


@router.post("/login", response_model=Me)
async def login(body: LoginIn, request: Request, response: Response, state: State) -> Me:
    """Sign in with password and authenticator code (NFR-002). Sets the session and CSRF cookies."""
    client = request.client.host if request.client else "unknown"
    cfg = state.settings.auth
    error: auth.AuthError | None = None
    new: auth.NewSession | None = None
    async with state.db.session() as s:
        async with s.begin():  # failed attempts are audited too, so this commits either way
            try:
                new = await auth.login(
                    s,
                    state.redis,
                    username=body.username,
                    password=body.password,
                    totp_code=body.totp,
                    client=client,
                    max_failures=cfg.login_max_failures,
                    window_s=cfg.login_window_s,
                )
            except auth.AuthError as exc:
                error = exc
        if error is not None or new is None:
            assert error is not None
            raise Problem(error.status, error.detail)
        async with s.begin():
            op = await auth.resolve_session(s, new.token, idle=timedelta(hours=1))
    assert op is not None
    secure = cfg.cookie_secure
    max_age = cfg.session_idle_hours * 3600
    response.set_cookie(
        SESSION_COOKIE, new.token, httponly=True, samesite="strict", secure=secure, max_age=max_age, path="/"
    )
    response.set_cookie(
        CSRF_COOKIE,
        new.csrf_token,
        httponly=False,
        samesite="strict",
        secure=secure,
        max_age=max_age,
        path="/",
    )
    return Me(id=op.id, username=op.username, csrf_token=new.csrf_token)


@router.post("/logout", status_code=204)
async def logout(op: Operator, response: Response, state: State) -> None:
    async with state.db.session() as s, s.begin():
        await auth.logout(s, op.token_hash, op.id)
    response.delete_cookie(SESSION_COOKIE, path="/")
    response.delete_cookie(CSRF_COOKIE, path="/")


@router.get("/me", response_model=Me)
async def me(op: Operator) -> Me:
    return Me(id=op.id, username=op.username, csrf_token=op.csrf_token)
