"""graph.entity, graph.statement and graph.edge (03 §4, GRAPH-002).

An entity is the aggregate of its statements. A merged entity keeps its statements and points at the
entity it was merged into (`merged_into`); the root of that chain shows them all (GRAPH-003/004).
`graph.edge` is derived from the entity-typed statements and rebuilt per entity in the same
transaction as the write (ADR-0020), so the graph view never lags the statements.
"""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import (
    REAL,
    BigInteger,
    CheckConstraint,
    Computed,
    ForeignKey,
    ForeignKeyConstraint,
    Identity,
    Index,
    String,
    Text,
    func,
    text,
)
from sqlalchemy.dialects.postgresql import TSVECTOR
from sqlalchemy.orm import Mapped, mapped_column

from heimdall.core import fts
from heimdall.core.db import Base, created_at_col

ORIGINS = ("adapter", "operator", "ai")
AI_STATUSES = ("proposed", "accepted", "rejected")
# CORE-007: every value but entity references (IDs) is searchable; search counts live statements only.
STATEMENT_SEARCH_TSV = f"CASE WHEN prop_type = 'entity' THEN NULL ELSE {fts.tsvector('value')} END"
SUGGESTION_STATUSES = ("open", "accepted", "rejected")


def _in(column: str, values: tuple[str, ...]) -> str:
    return f"{column} IN ({', '.join(repr(v) for v in values)})"


class Entity(Base):
    __tablename__ = "entity"
    __table_args__ = (
        Index("ix_graph_entity_case_id_schema", "case_id", "schema"),
        Index("ix_graph_entity_merged_into", "merged_into", postgresql_where=text("merged_into IS NOT NULL")),
        {"schema": "graph"},
    )

    id: Mapped[str] = mapped_column(String(80), primary_key=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"))
    # The schema the entity shows: its own (`base_schema`), made more specific by what was merged
    # into it (a Company merged into a LegalEntity makes it a Company). Undo recomputes it.
    schema: Mapped[str] = mapped_column(String(80))
    base_schema: Mapped[str] = mapped_column(String(80))
    caption: Mapped[str] = mapped_column(Text, default="", server_default="")
    fingerprint: Mapped[str | None] = mapped_column(String(40), index=True)  # GRAPH-006
    merged_into: Mapped[str | None] = mapped_column(String(80))  # GRAPH-003/004
    created_at: Mapped[datetime] = created_at_col()
    updated_at: Mapped[datetime] = mapped_column(server_default=func.now())


class Statement(Base):
    __tablename__ = "statement"
    __table_args__ = (
        CheckConstraint(_in("origin", ORIGINS), name="origin"),
        CheckConstraint(f"ai_status IS NULL OR {_in('ai_status', AI_STATUSES)}", name="ai_status"),
        CheckConstraint("confidence >= 0 AND confidence <= 1", name="confidence"),
        ForeignKeyConstraint(
            ["evidence_sha256", "case_id"],
            ["evidence.item.sha256", "evidence.item.case_id"],
            name="fk_statement_evidence_item",
            ondelete="RESTRICT",
        ),
        # One live statement per (entity, prop, value, origin, adapter, evidence): seeing it again
        # moves last_seen instead of adding a row.
        Index("uq_graph_statement_key", "key", unique=True, postgresql_where=text("retracted_at IS NULL")),
        Index(
            "ix_graph_statement_case_id_proposed",
            "case_id",
            "run_id",
            postgresql_where=text("ai_status = 'proposed' AND retracted_at IS NULL"),
        ),
        Index("ix_graph_statement_value_norm", "value_norm", postgresql_where=text("value_norm IS NOT NULL")),
        Index(
            "ix_graph_statement_value_norm_trgm",
            "value_norm",
            postgresql_using="gin",
            postgresql_ops={"value_norm": "gin_trgm_ops"},
            postgresql_where=text("value_norm IS NOT NULL"),
        ),
        Index("ix_graph_statement_search_tsv", "search_tsv", postgresql_using="gin"),
        {"schema": "graph"},
    )

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    key: Mapped[str] = mapped_column(String(40))
    entity_id: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"), index=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"), index=True)
    prop: Mapped[str] = mapped_column(String(120))
    prop_type: Mapped[str] = mapped_column(String(20))  # FtM property type: email, entity, date, ...
    value: Mapped[str] = mapped_column(Text)
    value_norm: Mapped[str | None] = mapped_column(Text)
    lang: Mapped[str | None] = mapped_column(String(10))
    origin: Mapped[str] = mapped_column(String(20))
    adapter: Mapped[str | None] = mapped_column(String(80))
    run_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.adapter_run.id"), index=True)
    evidence_sha256: Mapped[str | None] = mapped_column(String(64))
    confidence: Mapped[float] = mapped_column(REAL, default=1.0, server_default="1.0")
    observed_at: Mapped[datetime]
    first_seen: Mapped[datetime]
    last_seen: Mapped[datetime]
    ai_status: Mapped[str | None] = mapped_column(String(20))
    # AI output (AI-002): provider, model, prompt version and the cited passage of the evidence
    # text, {"provider", "model", "prompt", "quote", "start", "end"}. Null for everything else.
    ai_meta: Mapped[dict[str, Any] | None]
    retracted_at: Mapped[datetime | None]
    search_tsv: Mapped[str | None] = mapped_column(
        TSVECTOR, Computed(STATEMENT_SEARCH_TSV, persisted=True), deferred=True
    )


class Edge(Base):
    """One edge of the case graph. `entity_id` is the entity whose statements produced it: the
    interval entity for an edge schema (`Ownership`: owner → asset, `rel_entity_id` set), or the
    source entity for any other entity-typed property (`UserAccount.owner`, `prop` set)."""

    __tablename__ = "edge"
    __table_args__ = (
        Index("ix_graph_edge_case_id_source_id", "case_id", "source_id"),
        Index("ix_graph_edge_case_id_target_id", "case_id", "target_id"),
        {"schema": "graph"},
    )

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"))
    entity_id: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"), index=True)
    source_id: Mapped[str] = mapped_column(String(80))
    target_id: Mapped[str] = mapped_column(String(80))
    rel_entity_id: Mapped[str | None] = mapped_column(String(80))
    schema: Mapped[str] = mapped_column(String(80))
    prop: Mapped[str | None] = mapped_column(String(120))
    directed: Mapped[bool] = mapped_column(default=True, server_default="true")


class MergeSuggestion(Base):
    """A pair of entities that may be one thing (GRAPH-003), for the operator to merge or keep apart.
    `rejected` also records pairs the operator split or un-merged, so resolution leaves them apart.
    The pair is stored in id order, one row per pair."""

    __tablename__ = "merge_suggestion"
    __table_args__ = (
        CheckConstraint(_in("status", SUGGESTION_STATUSES), name="status"),
        CheckConstraint("entity_a < entity_b", name="pair_order"),
        Index("uq_graph_merge_suggestion_pair", "entity_a", "entity_b", unique=True),
        Index("ix_graph_merge_suggestion_case_id_status", "case_id", "status"),
        {"schema": "graph"},
    )

    id: Mapped[str] = mapped_column(String(26), primary_key=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"))
    entity_a: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"))
    entity_b: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"), index=True)
    reason: Mapped[str] = mapped_column(Text)
    score: Mapped[float] = mapped_column(REAL)
    status: Mapped[str] = mapped_column(String(20), default="open", server_default="open")
    created_at: Mapped[datetime] = created_at_col()
    updated_at: Mapped[datetime] = mapped_column(server_default=func.now())


class MergeLog(Base):
    """One merge of `merged_id` into `kept_id` (GRAPH-004). Undo sets `undone_at`; the row stays."""

    __tablename__ = "merge_log"
    __table_args__ = (
        # An entity is merged into at most one other at a time.
        Index(
            "uq_graph_merge_log_merged_id",
            "merged_id",
            unique=True,
            postgresql_where=text("undone_at IS NULL"),
        ),
        {"schema": "graph"},
    )

    id: Mapped[str] = mapped_column(String(26), primary_key=True)
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"), index=True)
    kept_id: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"), index=True)
    merged_id: Mapped[str] = mapped_column(ForeignKey("graph.entity.id", ondelete="CASCADE"))
    actor: Mapped[str] = mapped_column(String(80))  # operator | system (strong-ID auto-merge)
    reason: Mapped[str] = mapped_column(Text)
    suggestion_id: Mapped[str | None] = mapped_column(
        ForeignKey("graph.merge_suggestion.id", ondelete="SET NULL")
    )
    ts: Mapped[datetime] = mapped_column(server_default=func.now())
    undone_at: Mapped[datetime | None]
