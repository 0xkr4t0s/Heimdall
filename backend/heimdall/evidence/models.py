"""evidence.item and evidence.integrity_check (03 §4, EVD-001/002/005/007/008)."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import BigInteger, Computed, ForeignKey, Identity, Index, String, Text
from sqlalchemy.dialects.postgresql import BIT, TSVECTOR, BitString
from sqlalchemy.engine import Dialect
from sqlalchemy.orm import Mapped, mapped_column
from sqlalchemy.types import TypeDecorator

from heimdall.core import fts
from heimdall.core.db import Base

ORIGINS = ("upload", "capture", "download", "api", "derived")


class Phash(TypeDecorator[str]):
    """A 64-bit perceptual hash: `bit(64)` in Postgres, so the database can compute Hamming
    distance (`bit_count(a # b)`); 16 hex digits in Python (03 §4, core.imaging)."""

    impl = BIT(64)
    cache_ok = True

    def process_bind_param(self, value: str | None, dialect: Dialect) -> Any:
        return None if value is None else BitString.from_int(int(value, 16), 64)

    def process_result_value(self, value: Any, dialect: Dialect) -> str | None:
        return None if value is None else f"{int(str(value), 2):016x}"


class EvidenceItem(Base):
    __tablename__ = "item"
    __table_args__ = (
        Index("ix_item_text_extracted", "text_extracted", postgresql_using="gin"),
        {"schema": "evidence"},
    )

    sha256: Mapped[str] = mapped_column(String(64), primary_key=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="RESTRICT"), primary_key=True)
    size: Mapped[int] = mapped_column(BigInteger)
    mime: Mapped[str] = mapped_column(String(120))
    original_name: Mapped[str | None] = mapped_column(String(500))
    captured_at: Mapped[datetime]
    source_url: Mapped[str | None] = mapped_column(Text)
    origin: Mapped[str] = mapped_column(String(20))
    adapter: Mapped[str | None] = mapped_column(String(80))
    adapter_version: Mapped[str | None] = mapped_column(String(40))
    run_id: Mapped[str | None] = mapped_column(String(26), index=True)
    derived_from_sha256: Mapped[str | None] = mapped_column(String(64))
    transform: Mapped[dict[str, Any] | None]
    phash: Mapped[str | None] = mapped_column(Phash())  # images only (MV-002/004/014)
    # Global search (CORE-007): the item's text (evidence.text), and Postgres's index of it.
    text_content: Mapped[str | None] = mapped_column(Text, deferred=True)
    text_extracted: Mapped[str | None] = mapped_column(
        TSVECTOR, Computed(fts.tsvector("text_content"), persisted=True), deferred=True
    )
    archive_urls: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    deleted_at: Mapped[datetime | None]
    tombstone_reason: Mapped[str | None] = mapped_column(Text)


class IntegrityCheck(Base):
    __tablename__ = "integrity_check"
    __table_args__ = {"schema": "evidence"}

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    sha256: Mapped[str] = mapped_column(String(64), index=True)
    checked_at: Mapped[datetime]
    ok: Mapped[bool]
    observed_sha256: Mapped[str | None] = mapped_column(String(64))
    detail: Mapped[str | None] = mapped_column(Text)
