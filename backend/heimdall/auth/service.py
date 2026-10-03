"""Single-operator auth (NFR-002, 06 §5): Argon2id password + TOTP, server-side sessions, CSRF tokens.

Session cookies hold a random token; only its SHA-256 is stored. TOTP codes cannot be replayed:
the last accepted time step is stored and older-or-equal steps are rejected.
"""

from __future__ import annotations

import secrets
import time
from dataclasses import dataclass
from datetime import timedelta

import pyotp
from argon2 import PasswordHasher
from argon2.exceptions import InvalidHashError, VerificationError
from redis.asyncio import Redis
from sqlalchemy import delete, func, select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.auth.models import Operator, Session
from heimdall.core.canonical import sha256_hex
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow

_hasher = PasswordHasher()  # argon2-cffi defaults: Argon2id, RFC 9106 low-memory profile
ISSUER = "Heimdall"
TOUCH_EVERY = timedelta(seconds=60)


class AuthError(Exception):
    def __init__(self, detail: str, *, status: int = 401) -> None:
        super().__init__(detail)
        self.detail = detail
        self.status = status


@dataclass(frozen=True)
class NewOperator:
    operator: Operator
    totp_secret: str
    provisioning_uri: str


@dataclass(frozen=True)
class NewSession:
    token: str  # goes in the HttpOnly cookie; never stored
    csrf_token: str


def hash_password(password: str) -> str:
    return _hasher.hash(password)


def validate_password(password: str) -> None:
    if len(password) < 12:
        raise AuthError("use at least 12 characters", status=422)


async def create_operator(session: AsyncSession, *, username: str, password: str) -> NewOperator:
    if await session.scalar(select(func.count()).select_from(Operator)):
        raise AuthError("an operator already exists; Heimdall has one account", status=409)
    validate_password(password)
    secret = pyotp.random_base32()
    op = Operator(id=new_id(), username=username, password_hash=hash_password(password), totp_secret=secret)
    session.add(op)
    await session.flush()
    await audit(
        session,
        actor="system",
        action="operator.create",
        subject_type="operator",
        subject_id=op.id,
        details={"username": username},
    )
    uri = pyotp.TOTP(secret).provisioning_uri(name=username, issuer_name=ISSUER)
    return NewOperator(op, secret, uri)


async def reset_totp(session: AsyncSession, username: str) -> NewOperator:
    op = await session.scalar(select(Operator).where(Operator.username == username))
    if op is None:
        raise AuthError("no such operator", status=404)
    op.totp_secret = pyotp.random_base32()
    op.totp_last_counter = 0
    await session.execute(delete(Session).where(Session.operator_id == op.id))
    await audit(
        session, actor="system", action="operator.reset_totp", subject_type="operator", subject_id=op.id
    )
    uri = pyotp.TOTP(op.totp_secret).provisioning_uri(name=username, issuer_name=ISSUER)
    return NewOperator(op, op.totp_secret, uri)


def _totp_counter(secret: str, code: str, now: float, last_counter: int) -> int | None:
    """Return the matching time step (±1 step of clock drift), or None. Steps already used are refused."""
    totp = pyotp.TOTP(secret)
    if not (code.isdigit() and len(code) == totp.digits):
        return None
    current = int(now // totp.interval)
    for counter in (current - 1, current, current + 1):
        if counter > last_counter and secrets.compare_digest(totp.at(counter * totp.interval), code):
            return counter
    return None


def _failure_key(username: str, client: str) -> str:
    return f"login-fail:{sha256_hex(username.lower())[:16]}:{client}"


async def login(
    session: AsyncSession,
    redis: Redis,
    *,
    username: str,
    password: str,
    totp_code: str,
    client: str,
    max_failures: int,
    window_s: int,
    now: float | None = None,
) -> NewSession:
    key = _failure_key(username, client)
    failures = int(await redis.get(key) or 0)
    if failures >= max_failures:
        await audit(
            session,
            actor="operator",
            action="auth.login_blocked",
            details={"username": username, "client": client},
        )
        raise AuthError("too many failed sign-ins; wait 15 minutes and try again", status=429)

    op = await session.scalar(select(Operator).where(Operator.username == username))
    ok_password = False
    if op is not None:
        try:
            ok_password = _hasher.verify(op.password_hash, password)
        except (VerificationError, InvalidHashError):
            ok_password = False
    else:
        _hasher.hash(password)  # spend the same time as a real check
    counter = (
        _totp_counter(op.totp_secret, totp_code, time.time() if now is None else now, op.totp_last_counter)
        if op is not None and ok_password
        else None
    )
    if op is None or counter is None:
        pipe = redis.pipeline()
        pipe.incr(key)
        pipe.expire(key, window_s)
        await pipe.execute()
        await audit(
            session,
            actor="operator",
            action="auth.login_failed",
            details={"username": username, "client": client},
        )
        raise AuthError("username, password or code is wrong")

    op.totp_last_counter = counter
    if _hasher.check_needs_rehash(op.password_hash):
        op.password_hash = hash_password(password)
    await redis.delete(key)
    token, csrf = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    session.add(
        Session(token_hash=sha256_hex(token), operator_id=op.id, csrf_token=csrf, last_seen_at=utcnow())
    )
    await audit(
        session,
        actor="operator",
        action="auth.login",
        subject_type="operator",
        subject_id=op.id,
        details={"client": client},
    )
    await session.flush()
    return NewSession(token, csrf)


@dataclass(frozen=True)
class CurrentOperator:
    id: str
    username: str
    csrf_token: str
    token_hash: str


async def resolve_session(session: AsyncSession, token: str, *, idle: timedelta) -> CurrentOperator | None:
    row = await session.get(Session, sha256_hex(token))
    if row is None:
        return None
    now = utcnow()
    if now - row.last_seen_at > idle:
        await session.delete(row)
        await session.flush()
        return None
    if now - row.last_seen_at > TOUCH_EVERY:
        row.last_seen_at = now
    op = await session.get(Operator, row.operator_id)
    if op is None:
        return None
    return CurrentOperator(op.id, op.username, row.csrf_token, row.token_hash)


async def logout(session: AsyncSession, token_hash: str, operator_id: str) -> None:
    await session.execute(delete(Session).where(Session.token_hash == token_hash))
    await audit(
        session, actor="operator", action="auth.logout", subject_type="operator", subject_id=operator_id
    )
