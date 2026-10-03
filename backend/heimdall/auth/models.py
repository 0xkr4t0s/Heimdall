"""Operator account and sessions (NFR-002, 06 §5). Single operator by design."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import BigInteger, ForeignKey, String
from sqlalchemy.orm import Mapped, mapped_column

from heimdall.core.db import Base, created_at_col, ulid_pk


class Operator(Base):
    __tablename__ = "operator"
    __table_args__ = {"schema": "core"}

    id: Mapped[str] = ulid_pk()
    username: Mapped[str] = mapped_column(String(80), unique=True)
    password_hash: Mapped[str] = mapped_column(String(200))
    totp_secret: Mapped[str] = mapped_column(String(64))
    totp_last_counter: Mapped[int] = mapped_column(BigInteger, default=0, server_default="0")
    created_at: Mapped[datetime] = created_at_col()


class Session(Base):
    __tablename__ = "session"
    __table_args__ = {"schema": "core"}

    token_hash: Mapped[str] = mapped_column(String(64), primary_key=True)  # sha256 of the cookie value
    operator_id: Mapped[str] = mapped_column(ForeignKey("core.operator.id", ondelete="CASCADE"))
    csrf_token: Mapped[str] = mapped_column(String(64))
    created_at: Mapped[datetime] = created_at_col()
    last_seen_at: Mapped[datetime]
