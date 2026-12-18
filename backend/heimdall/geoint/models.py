"""geoint.investigation, geoint.clue, geoint.candidate and geoint.step (03 §4, 13 §7, GEO-010).

Investigation state is workflow data, not graph data: many proposals are thrown away. Only a
candidate the operator confirms reaches the graph, as an `HdGeolocation` (`entity_id`).
"""

from __future__ import annotations

import json
from datetime import datetime
from typing import Any

from sqlalchemy import (
    REAL,
    BigInteger,
    CheckConstraint,
    ColumnElement,
    ForeignKey,
    ForeignKeyConstraint,
    Identity,
    Index,
    Integer,
    String,
    Text,
    func,
    text,
)
from sqlalchemy.dialects.postgresql import ARRAY, JSONB
from sqlalchemy.engine import Dialect
from sqlalchemy.orm import Mapped, mapped_column
from sqlalchemy.types import UserDefinedType

from heimdall.core.db import Base, created_at_col, ulid_pk
from heimdall.geoint.types import (
    CANDIDATE_ORIGINS,
    CANDIDATE_STATUSES,
    CLUE_ORIGINS,
    CLUE_STATUSES,
    INVESTIGATION_STATUSES,
    MODES,
    STEP_KINDS,
    SUBJECT_KINDS,
)


def _in(column: str, values: tuple[str, ...]) -> str:
    return f"{column} IN ({', '.join(repr(v) for v in values)})"


class Geometry(UserDefinedType[dict[str, Any]]):
    """PostGIS `geometry(Geometry, 4326)`, exchanged as GeoJSON dicts. Writes go through
    `ST_GeomFromGeoJSON`, reads through `ST_AsGeoJSON`, so no GIS library is needed in Python."""

    cache_ok = True

    def get_col_spec(self, **_kw: Any) -> str:
        return "geometry(Geometry,4326)"

    def bind_processor(self, dialect: Dialect) -> Any:
        def process(value: dict[str, Any] | None) -> str | None:
            return None if value is None else json.dumps(value)

        return process

    def result_processor(self, dialect: Dialect, coltype: object) -> Any:
        def process(value: str | None) -> dict[str, Any] | None:
            return None if value is None else json.loads(value)

        return process

    def bind_expression(self, bindvalue: Any) -> ColumnElement[Any]:
        return func.ST_SetSRID(func.ST_GeomFromGeoJSON(bindvalue), 4326, type_=self)

    def column_expression(self, colexpr: Any) -> ColumnElement[Any]:
        return func.ST_AsGeoJSON(colexpr, 7, type_=self)


class Investigation(Base):
    __tablename__ = "investigation"
    __table_args__ = (
        CheckConstraint(_in("subject_kind", SUBJECT_KINDS), name="subject_kind"),
        CheckConstraint(_in("status", INVESTIGATION_STATUSES), name="status"),
        CheckConstraint(_in("mode", MODES), name="mode"),
        ForeignKeyConstraint(
            ["subject_sha256", "case_id"],
            ["evidence.item.sha256", "evidence.item.case_id"],
            name="fk_investigation_subject_item",
            ondelete="RESTRICT",
        ),
        Index("ix_geoint_investigation_case_id_updated_at", "case_id", "updated_at"),
        Index("ix_geoint_investigation_subject_sha256", "subject_sha256"),
        {"schema": "geoint"},
    )

    id: Mapped[str] = ulid_pk()
    case_id: Mapped[str] = mapped_column(ForeignKey("core.case.id", ondelete="CASCADE"))
    subject_sha256: Mapped[str] = mapped_column(String(64))
    subject_kind: Mapped[str] = mapped_column(String(10))
    title: Mapped[str] = mapped_column(String(300), default="", server_default="")
    status: Mapped[str] = mapped_column(String(20), default="open", server_default="open")
    # The API and service default to "autopilot" (13 §4); the column default stays as migrated.
    mode: Mapped[str] = mapped_column(String(20), default="autopilot", server_default="step")
    budget: Mapped[dict[str, Any]]  # 13 §4: max_rounds, max_tool_calls, max_input_tokens
    used: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    skills: Mapped[list[str]] = mapped_column(ARRAY(Text), default=list, server_default="{}")
    # The agent runtime's state (13 §4, `geoint.types.AgentState`); written only by heimdall.jobs.agent.
    agent: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    created_at: Mapped[datetime] = created_at_col()
    updated_at: Mapped[datetime] = mapped_column(server_default=func.now())


class Clue(Base):
    __tablename__ = "clue"
    __table_args__ = (
        CheckConstraint(_in("origin", CLUE_ORIGINS), name="origin"),
        CheckConstraint(_in("status", CLUE_STATUSES), name="status"),
        CheckConstraint("confidence >= 0 AND confidence <= 1", name="confidence"),
        CheckConstraint("bbox IS NULL OR cardinality(bbox) = 4", name="bbox"),
        {"schema": "geoint"},
    )

    id: Mapped[str] = ulid_pk()
    investigation_id: Mapped[str] = mapped_column(
        ForeignKey("geoint.investigation.id", ondelete="CASCADE"), index=True
    )
    frame_sha256: Mapped[str | None] = mapped_column(String(64))
    type: Mapped[str] = mapped_column(String(40))  # 13 §5.3
    value: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    summary: Mapped[str] = mapped_column(Text, default="", server_default="")
    bbox: Mapped[list[float] | None] = mapped_column(ARRAY(REAL))  # [x0, y0, x1, y1], normalised
    origin: Mapped[str] = mapped_column(String(20))
    status: Mapped[str] = mapped_column(String(20), default="proposed", server_default="proposed")
    confidence: Mapped[float] = mapped_column(REAL, default=0.5, server_default="0.5")
    constraints: Mapped[list[dict[str, Any]]] = mapped_column(
        JSONB, default=list, server_default="[]"
    )  # 13 §5.4
    skill: Mapped[str | None] = mapped_column(String(120))  # <skill-id>@<version>
    run_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.adapter_run.id"))
    evidence_sha256: Mapped[str | None] = mapped_column(String(64))
    ai_meta: Mapped[dict[str, Any] | None]  # provider, model, prompt version (AI-002)
    created_at: Mapped[datetime] = created_at_col()
    decided_at: Mapped[datetime | None]


class Candidate(Base):
    __tablename__ = "candidate"
    __table_args__ = (
        CheckConstraint(_in("origin", CANDIDATE_ORIGINS), name="origin"),
        CheckConstraint(_in("status", CANDIDATE_STATUSES), name="status"),
        CheckConstraint("confidence >= 0 AND confidence <= 1", name="confidence"),
        CheckConstraint("radius_m IS NULL OR radius_m > 0", name="radius_m"),
        Index("ix_geoint_candidate_geom", "geom", postgresql_using="gist"),
        {"schema": "geoint"},
    )

    id: Mapped[str] = ulid_pk()
    investigation_id: Mapped[str] = mapped_column(
        ForeignKey("geoint.investigation.id", ondelete="CASCADE"), index=True
    )
    geom: Mapped[dict[str, Any]] = mapped_column(Geometry())
    radius_m: Mapped[float | None] = mapped_column(REAL)
    label: Mapped[str] = mapped_column(String(300), default="", server_default="")
    reasoning: Mapped[str] = mapped_column(Text, default="", server_default="")
    rank: Mapped[int | None] = mapped_column(Integer)
    score: Mapped[float | None] = mapped_column(REAL)
    score_parts: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    confidence: Mapped[float] = mapped_column(REAL, default=0.5, server_default="0.5")
    status: Mapped[str] = mapped_column(String(20), default="proposed", server_default="proposed")
    eliminated_by: Mapped[str | None] = mapped_column(String(300))
    supports: Mapped[list[str]] = mapped_column(ARRAY(Text), default=list, server_default="{}")
    contradicts: Mapped[list[str]] = mapped_column(ARRAY(Text), default=list, server_default="{}")
    origin: Mapped[str] = mapped_column(String(20))
    run_id: Mapped[str | None] = mapped_column(ForeignKey("jobs.adapter_run.id"))
    ai_meta: Mapped[dict[str, Any] | None]
    entity_id: Mapped[str | None] = mapped_column(String(80))  # the HdGeolocation, once confirmed
    created_at: Mapped[datetime] = created_at_col()
    decided_at: Mapped[datetime | None]


class Step(Base):
    """One entry of the investigation's trail (13 §2.3). `seq` counts from 1 per investigation."""

    __tablename__ = "step"
    __table_args__ = (
        CheckConstraint(_in("kind", STEP_KINDS), name="kind"),
        Index("uq_geoint_step_investigation_id_seq", "investigation_id", "seq", unique=True),
        {"schema": "geoint"},
    )

    id: Mapped[int] = mapped_column(BigInteger, Identity(), primary_key=True)
    investigation_id: Mapped[str] = mapped_column(ForeignKey("geoint.investigation.id", ondelete="CASCADE"))
    seq: Mapped[int] = mapped_column(Integer)
    kind: Mapped[str] = mapped_column(String(20))
    payload: Mapped[dict[str, Any]] = mapped_column(default=dict, server_default="{}")
    run_id: Mapped[str | None] = mapped_column(String(26))
    job_id: Mapped[str | None] = mapped_column(String(26))
    ts: Mapped[datetime] = mapped_column(server_default=text("now()"))
