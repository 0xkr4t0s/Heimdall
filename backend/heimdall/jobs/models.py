"""jobs.* tables (03 §4, CORE-003/004)."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import BigInteger, Computed, ForeignKey, Identity, Index, Integer, String, Text, text
from sqlalchemy.dialects.postgresql import TSVECTOR
from sqlalchemy.orm import Mapped, mapped_column, relationship

from heimdall.core import fts
from heimdall.core.db import Base, created_at_col, ulid_pk

JOB_STATUSES = ("queued", "running", "succeeded", "partial", "failed", "cancelled")
RUN_STATUSES = ("queued", "running", "needs_human", "succeeded", "failed", "cancelled")
TERMINAL_RUN = frozenset({"succeeded", "failed", "cancelled"})
# Results whose text is also captured as evidence, where search finds it (CORE-007): not indexed twice.
TEXT_AS_EVIDENCE = ("OcrText", "Transcript")
RESULT_SEARCH_TSV = (
    f"CASE WHEN kind IN ({', '.join(repr(k) for k in TEXT_AS_EVIDENCE)}) THEN NULL "
    f"ELSE {fts.tsvector(fts.JSON_STRINGS.format(col='payload'))} END"
)


class Job(Base):
    __tablename__ = "job"
    __table_args__ = (
        Index(
            "ix_jobs_job_investigation_id",
            "investigation_id",
            postgresql_where=text("investigation_id IS NOT NULL"),
        ),
        {"schema": "jobs"},
    )

    id: Mapped[str] = ulid_pk()
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="RESTRICT"), index=True)
    # Set on the rounds and tool calls of a geolocation investigation (13 §4, ADR-0033): when such a
    # job finishes, the worker advances the investigation.
    investigation_id: Mapped[str | None] = mapped_column(
        ForeignKey("geoint.investigation.id", ondelete="SET NULL")
    )
    recipe: Mapped[str | None] = mapped_column(String(80))
    input: Mapped[dict[str, Any]]
    status: Mapped[str] = mapped_column(String(20), default="queued", server_default="queued")
    cancel_requested: Mapped[bool] = mapped_column(default=False, server_default="false")
    created_at: Mapped[datetime] = created_at_col()
    started_at: Mapped[datetime | None]
    finished_at: Mapped[datetime | None]

    runs: Mapped[list[AdapterRun]] = relationship(back_populates="job", order_by="AdapterRun.id")


class AdapterRun(Base):
    __tablename__ = "adapter_run"
    __table_args__ = {"schema": "jobs"}

    id: Mapped[str] = ulid_pk()
    job_id: Mapped[str] = mapped_column(ForeignKey("jobs.job.id", ondelete="CASCADE"), index=True)
    adapter: Mapped[str] = mapped_column(String(80), index=True)
    adapter_version: Mapped[str] = mapped_column(String(40))
    tool_version: Mapped[str | None] = mapped_column(String(80))
    config_hash: Mapped[str] = mapped_column(String(64))
    input: Mapped[dict[str, Any]]
    status: Mapped[str] = mapped_column(String(20), default="queued", server_default="queued", index=True)
    error_class: Mapped[str | None] = mapped_column(String(40))
    error_message: Mapped[str | None] = mapped_column(Text)
    egress_route: Mapped[str | None] = mapped_column(String(40))
    queue: Mapped[str] = mapped_column(String(20))
    started_at: Mapped[datetime | None]
    finished_at: Mapped[datetime | None]
    attempts: Mapped[int] = mapped_column(Integer, default=0, server_default="0")

    job: Mapped[Job] = relationship(back_populates="runs")


class RunEvent(Base):
    """Persisted SSE events. job_id is set on every row so a job's stream replays in one query;
    run_id is null for job-level events (job_status, waiting_for_input)."""

    __tablename__ = "run_event"
    __table_args__ = {"schema": "jobs"}

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    job_id: Mapped[str] = mapped_column(ForeignKey("jobs.job.id", ondelete="CASCADE"), index=True)
    run_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.adapter_run.id", ondelete="CASCADE"))
    ts: Mapped[datetime] = created_at_col()
    type: Mapped[str] = mapped_column(String(30))
    payload: Mapped[dict[str, Any]]


class RunResult(Base):
    __tablename__ = "run_result"
    __table_args__ = (
        Index("ix_run_result_search_tsv", "search_tsv", postgresql_using="gin"),
        {"schema": "jobs"},
    )

    id: Mapped[str] = ulid_pk()
    run_id: Mapped[str] = mapped_column(ForeignKey("jobs.adapter_run.id", ondelete="CASCADE"), index=True)
    kind: Mapped[str] = mapped_column(String(80), index=True)
    payload: Mapped[dict[str, Any]]
    created_at: Mapped[datetime] = created_at_col()
    search_tsv: Mapped[str | None] = mapped_column(  # CORE-007: every string in the payload
        TSVECTOR, Computed(RESULT_SEARCH_TSV, persisted=True), deferred=True
    )
