"""`ctx.geoint`: what an `ai` adapter run writes to a geolocation investigation (13 §4, GEO-010).

Each call is one transaction through `heimdall.geoint.service` with the run as the writer, and
streams a `geoint` run event naming the investigation and what changed.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Mapping, Sequence
from typing import Any, Literal

from redis.asyncio import Redis
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.core.db import Database
from heimdall.core.errors import ParseError
from heimdall.geoint import service
from heimdall.geoint.service import GeointError, Writer
from heimdall.geoint.types import CandidateIn, CandidateScore, ClueIn, StepKind, Usage
from heimdall.jobs.events import add_event, publish


class WorkerGeoint:
    def __init__(
        self, *, db: Database, redis: Redis, adapter: str, case_id: str, run_id: str, job_id: str
    ) -> None:
        self._db = db
        self._redis = redis
        self._adapter = adapter
        self._case_id = case_id
        self._run_id = run_id
        self._job_id = job_id

    def _writer(self, ai: Mapping[str, str] | None = None) -> Writer:
        return Writer(
            actor=f"adapter:{self._adapter}",
            run_id=self._run_id,
            job_id=self._job_id,
            ai_meta=dict(ai) if ai else None,
        )

    async def _write[T](
        self,
        investigation_id: str,
        what: str,
        write: Callable[[AsyncSession], Awaitable[T]],
        ids: Callable[[T], list[str] | int | None],
    ) -> T:
        async with self._db.session() as s, s.begin():
            try:
                out = await write(s)
            except GeointError as exc:
                raise ParseError(f"geoint {what}: {exc.detail}") from exc
            payload: dict[str, Any] = {"investigation_id": investigation_id, "what": what}
            changed = ids(out)
            if changed is not None:
                payload["ids" if isinstance(changed, list) else "seq"] = changed
            event = await add_event(
                s, job_id=self._job_id, run_id=self._run_id, type_="geoint", payload=payload
            )
        await publish(self._redis, event, self._adapter)
        return out

    async def add_clues(
        self, investigation_id: str, clues: Sequence[ClueIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        if not ai:
            raise ParseError("ai adapters state the model and prompt of their output (AI-002): pass ai=")
        rows = await self._write(
            investigation_id,
            "clues",
            lambda s: service.add_clues(s, investigation_id, clues, self._writer(ai), case_id=self._case_id),
            lambda rows: [r.id for r in rows],
        )
        return [r.id for r in rows]

    async def add_candidates(
        self, investigation_id: str, candidates: Sequence[CandidateIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        if not ai:
            raise ParseError("ai adapters state the model and prompt of their output (AI-002): pass ai=")
        rows = await self._write(
            investigation_id,
            "candidates",
            lambda s: service.add_candidates(
                s, investigation_id, candidates, self._writer(ai), case_id=self._case_id
            ),
            lambda rows: [r.id for r in rows],
        )
        return [r.id for r in rows]

    async def score_candidates(self, investigation_id: str, scores: Sequence[CandidateScore]) -> None:
        await self._write(
            investigation_id,
            "scores",
            lambda s: service.score_candidates(
                s, investigation_id, scores, self._writer(), case_id=self._case_id
            ),
            lambda rows: [r.id for r in rows],
        )

    async def add_step(self, investigation_id: str, kind: StepKind, payload: dict[str, Any]) -> int:
        step = await self._write(
            investigation_id,
            "step",
            lambda s: service.run_step(
                s, investigation_id, self._writer(), case_id=self._case_id, kind=kind, payload=payload
            ),
            lambda st: st.seq,
        )
        return step.seq

    async def update(
        self,
        investigation_id: str,
        *,
        status: Literal["open", "running", "waiting"] | None = None,
        skills: Sequence[str] | None = None,
        used: Usage | None = None,
    ) -> None:
        await self._write(
            investigation_id,
            "investigation",
            lambda s: service.record_run(
                s,
                investigation_id,
                self._writer(),
                case_id=self._case_id,
                status=status,
                skills=skills,
                used=used,
            ),
            lambda _inv: None,
        )
