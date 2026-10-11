"""core.case and core.note (03 §4, CORE-001/002/010)."""

from __future__ import annotations

from datetime import datetime

from sqlalchemy import CheckConstraint, Computed, ForeignKey, Index, String, Text, func
from sqlalchemy.dialects.postgresql import ARRAY, TSVECTOR
from sqlalchemy.orm import Mapped, mapped_column

from heimdall.core import fts
from heimdall.core.db import Base, created_at_col, ulid_pk

CASE_STATUSES = ("open", "archived")
# ADR-0010: which LLM may see the case's material. heimdall.ai.policy applies it.
LLM_POLICIES = ("hosted", "local_only", "disabled")


class Case(Base):
    __tablename__ = "case"
    __table_args__ = (
        CheckConstraint(f"llm_policy IN ({', '.join(repr(p) for p in LLM_POLICIES)})", name="llm_policy"),
        {"schema": "core"},
    )

    id: Mapped[str] = ulid_pk()
    title: Mapped[str] = mapped_column(String(300))
    description: Mapped[str] = mapped_column(Text, default="", server_default="")
    tags: Mapped[list[str]] = mapped_column(ARRAY(Text), default=list, server_default="{}")
    status: Mapped[str] = mapped_column(String(20), default="open", server_default="open")
    # 06 §4: actions visible to third parties (archive submissions, ...) are off until switched on.
    noisy_actions: Mapped[bool] = mapped_column(default=False, server_default="false")
    llm_policy: Mapped[str] = mapped_column(String(20), default="hosted", server_default="hosted")
    created_at: Mapped[datetime] = created_at_col()
    updated_at: Mapped[datetime] = mapped_column(server_default=func.now(), onupdate=func.now())


class Note(Base):
    __tablename__ = "note"
    __table_args__ = (
        Index("ix_note_search_tsv", "search_tsv", postgresql_using="gin"),
        {"schema": "core"},
    )

    id: Mapped[str] = ulid_pk()
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"), index=True)
    entity_id: Mapped[str | None] = mapped_column(
        ForeignKey("graph.entity.id", ondelete="CASCADE"), default=None, index=True
    )
    body_md: Mapped[str] = mapped_column(Text)
    search_tsv: Mapped[str | None] = mapped_column(  # CORE-007
        TSVECTOR, Computed(fts.tsvector("body_md"), persisted=True), deferred=True
    )
    created_at: Mapped[datetime] = created_at_col()
    updated_at: Mapped[datetime] = mapped_column(server_default=func.now(), onupdate=func.now())
