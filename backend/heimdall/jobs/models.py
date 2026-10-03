"""jobs.* tables (03 §4, CORE-003/004)."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from sqlalchemy import BigInteger, ForeignKey, Identity, Integer, String, Text
from sqlalchemy.orm import Mapped, mapped_column, relationship

from heimdall.core.db import Base, created_at_col, ulid_pk

JOB_STATUSES = ("queued", "running", "succeeded", "partial", "failed", "cancelled")
RUN_STATUSES = ("queued", "running", "needs_human", "succeeded", "failed", "cancelled")
TERMINAL_RUN = frozenset({"succeeded", "failed", "cancelled"})


class Job(Base):
    __tablename__ = "job"
    __table_args__ = {"schema": "jobs"}

    id: Mapped[str] = ulid_pk()
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="RESTRICT"), index=True)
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
    __table_args__ = {"schema": "jobs"}

    id: Mapped[str] = ulid_pk()
    run_id: Mapped[str] = mapped_column(ForeignKey("jobs.adapter_run.id", ondelete="CASCADE"), index=True)
    kind: Mapped[str] = mapped_column(String(80), index=True)
    payload: Mapped[dict[str, Any]]
    created_at: Mapped[datetime] = created_at_col()
