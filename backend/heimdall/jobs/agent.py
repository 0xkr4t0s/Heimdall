"""The geolocation agent runtime (13 §4, §6; GEO-011, GEO-014; ADR-0033).

An investigation runs in rounds. A round is one run of the agent adapter
(`HEIMDALL_GEOINT__AGENT_ADAPTER`), started here as an ordinary job. Through `ctx.geoint.finish_round`
the round says which tools it wants and whether it is done. When its job has finished, each tool call
is checked (tool list, installed and enabled, input, the outside-tool gate, the budget) and becomes
one more ordinary job; when those have finished, their results go into the trail for the next round,
and on autopilot the next round is queued.

Who moves it along: `advance`, which whoever sees a change calls. The worker calls it when a job
of an investigation ends, the API when the operator acts, and a sweep in the worker for anything a
crash left behind. Every change happens in one transaction that holds the investigation's row lock
and reads the state fresh, so calling `advance` twice, or from two workers at once, does the work
once: no round is queued twice and no result is recorded twice.

Lock order, the same everywhere so two transactions can't wait on each other: investigation row,
job rows, run rows, then the audit log's lock. A transaction that cancels jobs therefore locks them
before it writes its first audit entry (`_lock_jobs`). Job and run rows are locked `FOR NO KEY
UPDATE`, which a run's own inserts (events, results, evidence referring to the job) don't wait for:
those happen after the run took the audit lock, and a stronger lock here would deadlock with them.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass, field
from typing import Any

from pydantic import ValidationError
from redis.asyncio import Redis
from sqlalchemy import func, or_, select
from sqlalchemy.ext.asyncio import AsyncSession
from sqlalchemy.orm import selectinload

from heimdall.adapters.registry import Registry
from heimdall.ai import ledger
from heimdall.audit.service import append as audit
from heimdall.cases.models import Case
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.logging import get_logger
from heimdall.core.timeutil import utcnow
from heimdall.evidence.models import EvidenceItem
from heimdall.geoint import service as geoint
from heimdall.geoint.agent import (
    EVIDENCE_MAX,
    RESULTS_MAX,
    cut,
    cut_result,
    is_auto,
    is_tool,
    unique_requests,
)
from heimdall.geoint.models import Investigation
from heimdall.geoint.service import GeointError
from heimdall.geoint.types import (
    MAX_CALLS_PER_ROUND,
    AgentState,
    Budget,
    InvestigationView,
    ToolApproval,
    ToolBox,
    ToolCall,
    ToolEvidence,
    ToolOffer,
    ToolRequest,
    ToolResult,
    ToolStatus,
    Usage,
    Wait,
    WaitReason,
)
from heimdall.jobs import signals
from heimdall.jobs.adapter_state import adapter_state
from heimdall.jobs.events import publish
from heimdall.jobs.models import AdapterRun, Job, RunEvent, RunResult
from heimdall.jobs.queue import Enqueuer
from heimdall.jobs.service import (
    TERMINAL_JOB,
    JobRequestError,
    StagedJob,
    launch_job,
    stage_cancel,
    stage_job,
)

ROUND_RECIPE = "geolocate_round"
TOOL_RECIPE = "geolocate_tool"
OPERATOR = "operator"
SYSTEM = "system"  # autopilot: the runtime itself queued it
_FINAL = ("confirmed", "closed")  # the agent no longer runs on these (13 §7)

log = get_logger(module="jobs.agent")


@dataclass
class _Post:
    """What happens once the transaction has committed."""

    staged: list[StagedJob] = field(default_factory=list[StagedJob])
    events: list[tuple[RunEvent, str | None]] = field(default_factory=list[tuple[RunEvent, str | None]])
    cancels: list[str] = field(default_factory=list[str])


@dataclass
class _Tx:
    """One runtime transaction: the locked investigation, its parsed state, and what to do after."""

    s: AsyncSession
    inv: Investigation
    case: Case
    st: AgentState
    used: Usage
    budget: Budget
    post: _Post

    async def step(
        self, kind: str, payload: dict[str, Any], *, job_id: str | None = None, run_id: str | None = None
    ) -> None:
        await geoint.add_step(self.s, self.inv, kind, payload, run_id=run_id, job_id=job_id)

    def save(self) -> None:
        self.inv.agent = self.st.model_dump(mode="json")
        self.inv.used = self.used.model_dump()
        self.inv.updated_at = utcnow()


async def _count_ledger(s: AsyncSession, investigation_id: str, st: AgentState, used: Usage) -> Usage:
    """The token budget reads the AI spend ledger (AI-011): every `ctx.llm` call of the
    investigation's jobs is there, with the provider's own counts, whether or not the agent reports
    it. Adds what the ledger gained since the runtime last looked and notes how far it has counted."""
    spent = await ledger.totals(
        s, job_ids=select(Job.id).where(Job.investigation_id == investigation_id).scalar_subquery()
    )
    more_in = max(0, spent.input_tokens - st.ledger_input_tokens)
    more_out = max(0, spent.output_tokens - st.ledger_output_tokens)
    if not (more_in or more_out):
        return used
    st.ledger_input_tokens += more_in
    st.ledger_output_tokens += more_out
    return used.model_copy(
        update={"input_tokens": used.input_tokens + more_in, "output_tokens": used.output_tokens + more_out}
    )


class AgentRuntime:
    def __init__(
        self, db: Database, redis: Redis, enqueuer: Enqueuer, registry: Registry, settings: Settings
    ) -> None:
        self.db = db
        self.redis = redis
        self.enqueuer = enqueuer
        self.registry = registry
        self.settings = settings

    # ---------- the operator (API) ----------

    async def start(self, investigation_id: str) -> InvestigationView:
        """Run the agent in the investigation's mode: autopilot goes on to a shortlist, step mode
        runs one round."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if tx.st.phase != "idle":
                raise GeointError("the agent is already running", status=409)
            tx.st.once = tx.st.paused = False
            await self._operator(tx, "agent.start", mode=tx.inv.mode)
            await self._start_round(tx, actor=OPERATOR, strict=True)

        return await self._run(investigation_id, do)

    async def next_round(self, investigation_id: str) -> InvestigationView:
        """Run exactly one more round, then wait, whatever the mode. Calls held for the outside-tool
        approval are dropped: the operator chose to go on without them."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if tx.st.phase == "round" or any(c.state == "running" for c in tx.st.calls):
                raise GeointError("the agent is still running; wait for it, or pause it", status=409)
            tx.st.once = True
            await self._operator(tx, "agent.next", **self._declining(tx))
            await self._continue(tx)

        return await self._run(investigation_id, do)

    async def pause(self, investigation_id: str) -> InvestigationView:
        """Start nothing new. Jobs in flight finish and their results are kept."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if tx.st.paused:
                raise GeointError("the agent is already paused", status=409)
            if tx.st.phase == "idle":
                raise GeointError("the agent isn't running", status=409)
            tx.st.paused = True
            await self._operator(tx, "agent.pause")
            await self._advance(tx)

        return await self._run(investigation_id, do)

    async def resume(self, investigation_id: str) -> InvestigationView:
        """Carry on after a pause or a wait. Like `next_round`, it goes on without held calls."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if not (tx.st.paused or tx.inv.status == "waiting"):
                raise GeointError(f"nothing to resume: the investigation is {tx.inv.status}", status=409)
            if not tx.st.paused:
                tx.st.once = False
            await self._operator(tx, "agent.resume", **self._declining(tx))
            await self._continue(tx)

        return await self._run(investigation_id, do)

    async def cancel(self, investigation_id: str) -> InvestigationView:
        """Stop now: the round and tool jobs in flight are cancelled (CORE-005: within 10 s), calls
        that hadn't started are dropped, and the investigation is `open` again."""

        async def do(tx: _Tx) -> None:
            if tx.st.phase == "idle":
                raise GeointError("the agent isn't running", status=409)
            jobs = await self._lock_jobs(tx, self._in_flight(tx))
            cancelled = await self._stop(tx, jobs, "cancelled by the operator")
            if tx.inv.status not in _FINAL:
                tx.inv.status = "open"
            await self._operator(tx, "agent.cancel", round=tx.st.round, jobs=cancelled)

        return await self._run(investigation_id, do)

    async def allow_outside_tools(self, investigation_id: str) -> InvestigationView:
        """The one approval per investigation (13 §6): from now on its outside tools run without
        asking, and calls that were held for it start."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if not tx.case.noisy_actions:
                raise GeointError(
                    "noisy actions are off for this case, so outside tools aren't offered; turn them on",
                    status=409,
                )
            if tx.st.outside_tools == "allowed":
                raise GeointError("outside tools are already allowed for this investigation", status=409)
            tx.st.outside_tools = "allowed"
            tx.st.outside_tools_allowed_at = utcnow()
            offers = await self._offers(tx.s, tx.case, tx.st)
            await self._operator(
                tx,
                "outside_tools.allow",
                tools=[o.tool for o in offers if o.approval != "auto"],
                held=[c.id for c in tx.st.calls if c.state == "held"],
            )
            if tx.st.phase == "tools":
                if tx.st.wait is not None and tx.st.wait.reason == "outside_tools":
                    self._clear_wait(tx)
                await self._advance(tx)

        return await self._run(investigation_id, do)

    async def withdraw_outside_tools(self, investigation_id: str) -> InvestigationView:
        """Take the approval back: outside tool jobs in flight are cancelled, and the next outside
        call waits for the operator again."""

        async def do(tx: _Tx) -> None:
            self._operable(tx)
            if tx.st.outside_tools != "allowed":
                raise GeointError("outside tools aren't allowed for this investigation", status=409)
            outside = [c for c in tx.st.calls if c.state == "running" and c.outside]
            jobs = await self._lock_jobs(tx, [c.job_id for c in outside if c.job_id])
            for c in outside:
                await self._record(tx, c, "cancelled", detail="the operator withdrew outside tools")
            cancelled = await self._cancel_jobs(tx, jobs)
            tx.st.calls = [c for c in tx.st.calls if c not in outside]
            tx.st.outside_tools = "ask"
            tx.st.outside_tools_allowed_at = None
            await self._operator(tx, "outside_tools.withdraw", jobs=cancelled)
            if tx.st.phase == "tools":
                await self._advance(tx)

        return await self._run(investigation_id, do)

    async def tools(self, investigation_id: str, *, case_id: str | None = None) -> ToolBox:
        """What the agent is offered now and what is left of the budget (`ctx.geoint.tools`)."""
        async with self.db.session() as s:
            inv = await geoint.get_investigation(s, investigation_id)
            if case_id is not None and inv.case_id != case_id:
                raise GeointError("investigation not found", status=404)
            case = await s.get(Case, inv.case_id)
            assert case is not None
            st = AgentState.model_validate(inv.agent or {})
            used, budget = Usage.model_validate(inv.used or {}), Budget.model_validate(inv.budget)
            used = await _count_ledger(s, inv.id, st, used)  # this round's own calls so far included
            return ToolBox(
                round=st.round,
                mode=inv.mode,
                tools=await self._offers(s, case, st),
                outside_tools=st.outside_tools,
                rounds_left=max(0, budget.max_rounds - used.rounds),
                tool_calls_left=max(0, budget.max_tool_calls - used.tool_calls),
                input_tokens_left=max(0, budget.max_input_tokens - used.input_tokens),
            )

    # ---------- the round (ctx.geoint) ----------

    async def finish_round(
        self,
        investigation_id: str,
        *,
        case_id: str,
        job_id: str,
        run_id: str,
        tool_calls: Sequence[ToolRequest],
        done: str | None,
    ) -> None:
        """What the current round asks for. Nothing starts until its job has finished, so a retried
        run that calls this again simply replaces what it said the first time."""

        async def do(tx: _Tx) -> None:
            if tx.inv.case_id != case_id:
                raise GeointError("investigation not found", status=404)
            if tx.inv.status in _FINAL:
                raise GeointError(
                    f"the investigation is {tx.inv.status}; the agent can't change it", status=409
                )
            if tx.st.phase != "round" or tx.st.round_job_id != job_id:
                raise GeointError("only the investigation's current round can end a round", status=409)
            if done is not None and tool_calls:
                raise GeointError("a round that is done asks for no more tools", status=422)
            requests = unique_requests(tool_calls)
            if len(requests) > MAX_CALLS_PER_ROUND:
                raise GeointError(f"a round asks for at most {MAX_CALLS_PER_ROUND} tool calls", status=422)
            tx.st.calls = [
                ToolCall(
                    id=f"{tx.st.round}.{n}",
                    round=tx.st.round,
                    tool=r.tool,
                    input=r.input,
                    reason=r.reason,
                    requested_by=run_id,
                )
                for n, r in enumerate(requests, 1)
            ]
            tx.st.done = None if done is None else (cut(done, 1000) or "done")

        await self._run(investigation_id, do)

    # ---------- whoever sees a change ----------

    async def advance(self, investigation_id: str) -> None:
        """Move the investigation along if something it waits for has happened. Safe to call at any
        time and from anywhere; does nothing when there is nothing to do."""

        async def do(tx: _Tx) -> None:
            if tx.st.phase == "idle":
                return
            if tx.inv.status in _FINAL:  # confirmed or closed while it ran: the agent is out
                jobs = await self._lock_jobs(tx, self._in_flight(tx))
                cancelled = await self._stop(tx, jobs, f"the investigation is {tx.inv.status}")
                await tx.step("runtime", {"event": "stopped", "reason": tx.inv.status, "jobs": cancelled})
                return
            await self._advance(tx)

        try:
            await self._run(investigation_id, do)
        except GeointError as exc:
            if exc.status != 404:  # deleted with its case: nothing to advance
                raise

    async def sweep(self) -> int:
        """Advance every investigation the agent has something in flight for (or that is `running`):
        picks up one whose job ended, or that was closed, while no worker was there to see it.
        Returns how many it looked at."""
        in_flight = Investigation.agent["phase"].astext.in_(("round", "tools"))
        async with self.db.session() as s:
            ids = (
                await s.scalars(
                    select(Investigation.id)
                    .where(or_(Investigation.status == "running", in_flight))
                    .order_by(Investigation.id)
                )
            ).all()
        for investigation_id in ids:
            try:
                await self.advance(investigation_id)
            except Exception:
                log.exception("agent.sweep_failed", investigation_id=investigation_id)
        return len(ids)

    # ---------- the state machine ----------

    async def _run(self, investigation_id: str, fn: Callable[[_Tx], Awaitable[None]]) -> InvestigationView:
        post = _Post()
        async with self.db.session() as s, s.begin():
            inv = await geoint.locked(s, investigation_id)
            case = await s.get(Case, inv.case_id)
            assert case is not None
            tx = _Tx(
                s=s,
                inv=inv,
                case=case,
                st=AgentState.model_validate(inv.agent or {}),
                used=Usage.model_validate(inv.used or {}),
                budget=Budget.model_validate(inv.budget),
                post=post,
            )
            before = (inv.status, tx.st.model_dump(mode="json"), tx.used.model_dump())
            tx.used = await _count_ledger(s, inv.id, tx.st, tx.used)
            await fn(tx)
            if before != (inv.status, tx.st.model_dump(mode="json"), tx.used.model_dump()):
                tx.save()
            await s.flush()
            view = geoint.investigation_view(inv)
        for ev, adapter in post.events:
            await publish(self.redis, ev, adapter)
        for job_id in post.cancels:
            await signals.request_cancel(self.redis, job_id)  # running runs see this within a second
        for staged in post.staged:
            await launch_job(self.redis, self.enqueuer, staged)
        return view

    def _operable(self, tx: _Tx) -> None:
        if tx.inv.status == "closed":
            raise GeointError("the investigation is closed; reopen it first", status=409)
        if tx.inv.status == "confirmed":
            raise GeointError("the investigation is confirmed; the agent no longer runs on it", status=409)

    async def _operator(self, tx: _Tx, action: str, **details: Any) -> None:
        """An operator decision about the agent: audited, and an `operator` step in the trail."""
        await audit(
            tx.s,
            actor=OPERATOR,
            action=f"geoint.{action}",
            case_id=tx.inv.case_id,
            subject_type="investigation",
            subject_id=tx.inv.id,
            details=details,
        )
        await tx.step("operator", {"action": action, **details})

    def _declining(self, tx: _Tx) -> dict[str, Any]:
        """Going on while calls are held for the approval means going on without outside tools."""
        if tx.st.outside_tools == "ask" and any(c.state == "held" for c in tx.st.calls):
            tx.st.outside_tools = "declined"
            return {"outside_tools": "declined"}
        return {}

    def _clear_wait(self, tx: _Tx) -> None:
        tx.st.wait = None
        tx.inv.status = "running"

    async def _wait(
        self, tx: _Tx, reason: WaitReason, *, detail: str = "", tools: Sequence[str] = ()
    ) -> None:
        st = tx.st
        if (
            tx.inv.status == "waiting"
            and st.wait is not None
            and st.wait.reason == reason
            and st.wait.tools == list(tools)
        ):
            return  # already waiting for exactly this
        st.wait = Wait(reason=reason, detail=detail, tools=list(tools), since=utcnow())
        tx.inv.status = "waiting"
        payload: dict[str, Any] = {"event": "waiting", "reason": reason, "round": st.round}
        if detail:
            payload["detail"] = detail
        if reason == "outside_tools":
            payload["tools"] = list(tools)
            payload["calls"] = [
                {"call_id": c.id, "tool": c.tool, "input": c.input, "reason": c.reason}
                for c in st.calls
                if c.state == "held"
            ]
        await tx.step("runtime", payload)

    async def _continue(self, tx: _Tx) -> None:
        st = tx.st
        st.paused = False
        if st.phase == "idle":
            await self._start_round(tx, actor=OPERATOR, strict=True)
            return
        self._clear_wait(tx)
        await self._advance(tx)

    async def _advance(self, tx: _Tx) -> None:
        st = tx.st
        if st.phase == "round":
            job = await tx.s.get(Job, st.round_job_id) if st.round_job_id else None
            if job is not None and job.status not in TERMINAL_JOB:
                return  # still running (or queued again for a retry)
            if job is None or job.status != "succeeded":
                await self._round_failed(tx, job)
                return
            st.phase = "tools"
        if st.phase != "tools":
            return
        await self._tools_pass(tx)
        if any(c.state == "running" for c in st.calls):
            self._clear_wait(tx)
            return
        if st.paused:
            await self._wait(tx, "paused")
            return
        held = [c for c in st.calls if c.state == "held"]
        if held:
            await self._wait(tx, "outside_tools", tools=sorted({c.tool for c in held}))
            return
        # Every call of the round has its result: the round is over.
        st.phase, st.calls = "idle", []
        if st.done is not None:
            await self._wait(tx, "done", detail=st.done)
        elif st.budget_stop:
            await self._wait(tx, "budget.tool_calls", detail=self._spent(tx, "tool_calls"))
        elif st.once or tx.inv.mode == "step":
            await self._wait(tx, "step")
        else:
            await self._start_round(tx, actor=SYSTEM, strict=False)

    async def _round_failed(self, tx: _Tx, job: Job | None) -> None:
        st = tx.st
        run = None
        if job is not None:
            run = await tx.s.scalar(
                select(AdapterRun).where(AdapterRun.job_id == job.id).order_by(AdapterRun.id).limit(1)
            )
        status = job.status if job is not None else "failed"
        error = cut(run.error_message if run is not None else "the round's job no longer exists")
        st.phase, st.calls, st.done = "idle", [], None
        payload: dict[str, Any] = {"event": "round_failed", "round": st.round, "status": status}
        if run is not None and run.error_class:
            payload["error_class"] = run.error_class
        if error:
            payload["error"] = error
        await tx.step("runtime", payload, job_id=st.round_job_id, run_id=run.id if run is not None else None)
        await self._wait(tx, "round_failed", detail=error or f"round {st.round} was {status}")

    def _spent(self, tx: _Tx, what: str) -> str:
        return (
            f"{getattr(tx.used, what)} of {getattr(tx.budget, f'max_{what}')} {what.replace('_', ' ')} used"
        )

    async def _start_round(self, tx: _Tx, *, actor: str, strict: bool) -> None:
        """Queue the next round if the budget and the case allow it. `strict` (the operator asked for
        exactly this): a refusal is an error and nothing changes. Otherwise the investigation waits."""
        st = tx.st
        refusal: tuple[WaitReason, str] | None = None
        if tx.used.rounds >= tx.budget.max_rounds:
            refusal = ("budget.rounds", self._spent(tx, "rounds"))
        elif tx.used.input_tokens >= tx.budget.max_input_tokens:
            refusal = ("budget.input_tokens", self._spent(tx, "input_tokens"))
        elif tx.case.llm_policy == "disabled":
            refusal = ("round_failed", "AI is off for this case (llm_policy is disabled)")
        staged: StagedJob | None = None
        if refusal is None:
            agent = self.settings.geoint.agent_adapter
            try:
                async with tx.s.begin_nested():  # a refused job leaves no rows behind
                    staged = await stage_job(
                        tx.s,
                        self.registry,
                        case_id=tx.inv.case_id,
                        adapters=[agent],
                        input={"investigation_id": tx.inv.id, "round": st.round + 1},
                        recipe=ROUND_RECIPE,
                        actor=actor,
                        investigation_id=tx.inv.id,
                    )
            except JobRequestError as exc:
                refusal = ("round_failed", f"the agent adapter {agent} can't run: {_why(exc)}")
        if staged is None:
            assert refusal is not None
            if strict:
                why = f"{refusal[1]}; raise the budget to go on" if "budget" in refusal[0] else refusal[1]
                raise GeointError(why, status=409)
            await self._wait(tx, refusal[0], detail=refusal[1])
            return
        tx.post.staged.append(staged)
        tx.used.rounds += 1
        st.round += 1
        st.phase, st.round_job_id = "round", staged.job.id
        st.calls, st.done, st.budget_stop = [], None, False
        self._clear_wait(tx)

    async def _tools_pass(self, tx: _Tx) -> None:
        """Record every call whose job has ended, and start every call that may start now."""
        st = tx.st
        pending: list[ToolCall] = []
        for c in st.calls:
            if c.state == "running":
                job = await tx.s.get(Job, c.job_id) if c.job_id else None
                if job is None:
                    await self._record(tx, c, "failed", detail="its job no longer exists")
                elif job.status in TERMINAL_JOB:
                    await self._record_job(tx, c, job)
                else:
                    pending.append(c)
            elif st.paused or await self._dispatch(tx, c):
                pending.append(c)
        st.calls = pending

    async def _dispatch(self, tx: _Tx, c: ToolCall) -> bool:
        """Start the call as a job, or hold it for the approval (both: True), or refuse it with the
        reason as its result (False)."""
        st = tx.st

        async def refuse(detail: str) -> bool:
            await self._record(tx, c, "refused", detail=detail)
            return False

        reg = self.registry.get(c.tool)
        if reg is None or not is_tool(c.tool):
            return await refuse(f"{c.tool} is not a tool on offer")
        state = await adapter_state(tx.s, reg)
        if not state.enabled:
            return await refuse(f"{c.tool} is off ({state.reason})")
        try:
            validated = reg.adapter.Input.model_validate(c.input)
        except ValidationError as exc:
            problems = "; ".join(
                f"{'.'.join(str(p) for p in e['loc'])}: {e['msg']}" for e in exc.errors()[:5]
            )
            return await refuse(cut(f"input rejected by {c.tool}: {problems}"))
        c.outside = not is_auto(c.tool, self.settings.geoint.auto_tools) or reg.adapter.noisy(validated)
        if c.outside:
            if not tx.case.noisy_actions:
                return await refuse("noisy actions are off for this case, so outside tools don't run")
            if st.outside_tools == "declined":
                return await refuse("outside tools were not allowed for this investigation")
            if st.outside_tools == "ask":
                c.state = "held"
                return True
        if tx.used.tool_calls >= tx.budget.max_tool_calls:
            st.budget_stop = True
            return await refuse(f"the tool-call budget is used up ({self._spent(tx, 'tool_calls')})")
        try:
            async with tx.s.begin_nested():  # a refused job leaves no rows behind
                staged = await stage_job(
                    tx.s,
                    self.registry,
                    case_id=tx.inv.case_id,
                    adapters=[c.tool],
                    input=c.input,
                    recipe=TOOL_RECIPE,
                    actor=SYSTEM,
                    investigation_id=tx.inv.id,
                )
        except JobRequestError as exc:
            return await refuse(cut(_why(exc)))
        tx.post.staged.append(staged)
        tx.used.tool_calls += 1
        c.state, c.job_id = "running", staged.job.id
        await tx.step(
            "tool_call",
            {
                "call_id": c.id,
                "round": c.round,
                "tool": c.tool,
                "input": c.input,
                "reason": c.reason,
                "outside": c.outside,
                "requested_by": c.requested_by,
            },
            job_id=staged.job.id,
            run_id=staged.runs[0].id,
        )
        return True

    async def _record(
        self,
        tx: _Tx,
        c: ToolCall,
        status: ToolStatus,
        *,
        detail: str = "",
        run: AdapterRun | None = None,
        **more: Any,
    ) -> None:
        """The call's `tool_result` step: what the next round reads, and the trail's record of it."""
        result = ToolResult(
            call_id=c.id,
            round=c.round,
            tool=c.tool,
            input=c.input,
            reason=c.reason,
            status=status,
            detail=detail,
            job_id=c.job_id,
            run_id=run.id if run is not None else None,
            **more,
        )
        await tx.step("tool_result", result.model_dump(mode="json"), job_id=c.job_id, run_id=result.run_id)

    async def _record_job(self, tx: _Tx, c: ToolCall, job: Job) -> None:
        s = tx.s
        run = await s.scalar(
            select(AdapterRun)
            .where(AdapterRun.job_id == job.id, AdapterRun.adapter == c.tool)
            .order_by(AdapterRun.id)
            .limit(1)
        )
        if run is None:
            await self._record(tx, c, "failed", detail="its job has no run")
            return
        status: ToolStatus = (
            "succeeded"
            if run.status == "succeeded"
            else "cancelled"
            if run.status == "cancelled"
            else "failed"
        )
        summary = await s.scalar(
            select(RunEvent.payload["summary"].astext)
            .where(
                RunEvent.run_id == run.id,
                RunEvent.type == "run_status",
                RunEvent.payload["status"].astext == "succeeded",
            )
            .order_by(RunEvent.id.desc())
            .limit(1)
        )
        results = (
            await s.execute(
                select(RunResult.kind, RunResult.payload)
                .where(RunResult.run_id == run.id)
                .order_by(RunResult.id)
                .limit(RESULTS_MAX)
            )
        ).all()
        results_total = await s.scalar(
            select(func.count()).select_from(RunResult).where(RunResult.run_id == run.id)
        )
        captured = (
            EvidenceItem.run_id == run.id,
            EvidenceItem.case_id == tx.inv.case_id,
            EvidenceItem.deleted_at.is_(None),
        )
        evidence = (
            await s.execute(
                select(EvidenceItem.sha256, EvidenceItem.mime, EvidenceItem.size)
                .where(*captured)
                .order_by(EvidenceItem.captured_at, EvidenceItem.sha256)
                .limit(EVIDENCE_MAX)
            )
        ).all()
        evidence_total = await s.scalar(select(func.count()).select_from(EvidenceItem).where(*captured))
        await self._record(
            tx,
            c,
            status,
            detail=cut(run.error_message),
            run=run,
            error_class=run.error_class,
            summary=cut(summary),
            results=[cut_result(kind, dict(payload)) for kind, payload in results],
            results_total=int(results_total or 0),
            evidence=[ToolEvidence(sha256=sha, mime=mime, size=size) for sha, mime, size in evidence],
            evidence_total=int(evidence_total or 0),
        )

    # ---------- stopping ----------

    def _in_flight(self, tx: _Tx) -> list[str]:
        ids = [c.job_id for c in tx.st.calls if c.state == "running" and c.job_id]
        if tx.st.phase == "round" and tx.st.round_job_id:
            ids.append(tx.st.round_job_id)
        return ids

    async def _lock_jobs(self, tx: _Tx, job_ids: Sequence[str]) -> list[Job]:
        """Lock the jobs and their runs, in ID order, before the transaction touches the audit log."""
        if not job_ids:
            return []
        jobs = (
            await tx.s.scalars(
                select(Job)
                .where(Job.id.in_(job_ids))
                .order_by(Job.id)
                .with_for_update(key_share=True)
                .execution_options(populate_existing=True)
            )
        ).all()
        await tx.s.scalars(
            select(AdapterRun)
            .where(AdapterRun.job_id.in_(job_ids))
            .order_by(AdapterRun.id)
            .with_for_update(key_share=True)
            .execution_options(populate_existing=True)
        )
        for job in jobs:
            await tx.s.refresh(job, ["runs"])
        return list(jobs)

    async def _cancel_jobs(self, tx: _Tx, jobs: Sequence[Job]) -> list[str]:
        cancelled: list[str] = []
        for job in jobs:
            if job.status in TERMINAL_JOB:
                continue
            tx.post.events += await stage_cancel(
                tx.s, job, actor=OPERATOR, details={"investigation_id": tx.inv.id}
            )
            tx.post.cancels.append(job.id)
            cancelled.append(job.id)
        return cancelled

    async def _stop(self, tx: _Tx, jobs: Sequence[Job], detail: str) -> list[str]:
        """Cancel what is in flight and drop what hadn't started; each call still gets its result."""
        st = tx.st
        for c in st.calls:
            await self._record(tx, c, "cancelled", detail=detail)
        cancelled = await self._cancel_jobs(tx, jobs)
        st.phase, st.calls = "idle", []
        st.paused = st.once = st.budget_stop = False
        st.done = st.wait = None
        return cancelled

    # ---------- tools on offer ----------

    async def _offers(self, s: AsyncSession, case: Case, st: AgentState) -> list[ToolOffer]:
        """Installed adapters that are on and in the tool list. Outside tools are left out when the
        case's noisy-actions switch is off, or the operator went on without them."""
        offers: list[ToolOffer] = []
        for reg in self.registry:
            if not is_tool(reg.name) or not (await adapter_state(s, reg)).enabled:
                continue
            approval: ToolApproval
            if is_auto(reg.name, self.settings.geoint.auto_tools):
                approval = "auto"
            elif not case.noisy_actions or st.outside_tools == "declined":
                continue
            else:
                approval = "allowed" if st.outside_tools == "allowed" else "needed"
            offers.append(
                ToolOffer(
                    tool=reg.name,
                    title=reg.adapter.meta.title,
                    approval=approval,
                    input_schema=reg.adapter.Input.model_json_schema(),
                )
            )
        return offers


def _why(exc: JobRequestError) -> str:
    return "; ".join([exc.detail, *(str(e.get("msg", "")) for e in exc.errors)])


async def load_jobs(s: AsyncSession, investigation_id: str) -> Sequence[Job]:
    """The investigation's rounds and tool calls as jobs, oldest first."""
    return (
        await s.scalars(
            select(Job)
            .where(Job.investigation_id == investigation_id)
            .options(selectinload(Job.runs))
            .order_by(Job.id)
        )
    ).all()
