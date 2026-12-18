"""`ctx.geoint`: what an `ai` adapter run writes to a geolocation investigation (13 §4, GEO-010).

Each call is one transaction through `heimdall.geoint.service` with the run as the writer, and
streams a `geoint` run event naming the investigation and what changed.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Mapping, Sequence
from typing import Any, Literal

from redis.asyncio import Redis
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.ai import ledger
from heimdall.core.db import Database
from heimdall.core.errors import ParseError
from heimdall.geoint import service
from heimdall.geoint.service import GeointError, Writer
from heimdall.geoint.types import CandidateIn, CandidateScore, ClueIn, StepKind, ToolBox, ToolRequest, Usage
from heimdall.jobs.agent import AgentRuntime
from heimdall.jobs.events import add_event, publish
from heimdall.jobs.models import Job


class WorkerGeoint:
    def __init__(
        self,
        *,
        db: Database,
        redis: Redis,
        adapter: str,
        case_id: str,
        run_id: str,
        job_id: str,
        agent: AgentRuntime | None = None,
    ) -> None:
        self._db = db
        self._redis = redis
        self._adapter = adapter
        self._case_id = case_id
        self._run_id = run_id
        self._job_id = job_id
        self._agent = agent
        self._round_of: str | Literal[False] | None = False  # not looked up yet

    async def _is_round_of(self, investigation_id: str) -> bool:
        """Whether this run's job is a round the agent runtime started for that investigation."""
        if self._round_of is False:
            async with self._db.session() as s:
                self._round_of = await s.scalar(select(Job.investigation_id).where(Job.id == self._job_id))
        return self._round_of == investigation_id

    async def _in_ledger(self) -> bool:
        async with self._db.session() as s:
            return (await ledger.totals(s, job_ids=[self._job_id])).calls > 0

    def _runtime(self) -> AgentRuntime:
        if self._agent is None:
            raise ParseError("geoint: this run has no agent runtime")
        return self._agent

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
        if await self._is_round_of(investigation_id):
            # The runtime owns the status of an investigation it runs, and counts its rounds and
            # tool calls when it queues them (13 §4); a round reports the tokens it spent.
            status = None
            if used is not None:
                used = used.model_copy(update={"rounds": 0, "tool_calls": 0})
                if await self._in_ledger():
                    # Its `ctx.llm` calls are in the spend ledger, which the runtime counts (AI-011):
                    # counting the round's own report as well would count them twice.
                    used = used.model_copy(update={"input_tokens": 0, "output_tokens": 0})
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

    async def tools(self, investigation_id: str) -> ToolBox:
        try:
            return await self._runtime().tools(investigation_id, case_id=self._case_id)
        except GeointError as exc:
            raise ParseError(f"geoint tools: {exc.detail}") from exc

    async def finish_round(
        self, investigation_id: str, *, tool_calls: Sequence[ToolRequest] = (), done: str | None = None
    ) -> None:
        try:
            await self._runtime().finish_round(
                investigation_id,
                case_id=self._case_id,
                job_id=self._job_id,
                run_id=self._run_id,
                tool_calls=tool_calls,
                done=done,
            )
        except GeointError as exc:
            raise ParseError(f"geoint finish_round: {exc.detail}") from exc
        async with self._db.session() as s, s.begin():
            event = await add_event(
                s,
                job_id=self._job_id,
                run_id=self._run_id,
                type_="geoint",
                payload={"investigation_id": investigation_id, "what": "round"},
            )
        await publish(self._redis, event, self._adapter)
