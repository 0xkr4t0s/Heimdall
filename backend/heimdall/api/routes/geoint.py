"""Geolocation investigations (GEO-010, 13 §3, §7): open one on an image, keyframe or video, read
its clues, candidates and trail, and make the operator's decisions. The agent's rounds write through
`ctx.geoint`; everything here acts as the operator, including running, pausing and cancelling the
agent and the one approval for outside tools (GEO-011, GEO-014; 13 §4, §6)."""

from __future__ import annotations

from typing import Annotated, Any, Literal

from fastapi import APIRouter, Query
from pydantic import BaseModel, ConfigDict, Field

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.api.state import AppState
from heimdall.geoint import service
from heimdall.geoint.service import OPERATOR_WRITER, GeointError
from heimdall.geoint.types import (
    Bbox,
    Budget,
    CandidateIn,
    CandidateView,
    ClueIn,
    ClueType,
    ClueView,
    Constraint,
    GeointState,
    InvestigationView,
    Mode,
    SolverSummary,
    StepView,
    SubjectKind,
    ToolBox,
)
from heimdall.jobs.agent import AgentRuntime

router = APIRouter(tags=["geoint"], dependencies=[RequireOperator])


class InvestigationIn(BaseModel):
    model_config = ConfigDict(extra="forbid")
    subject_sha256: str = Field(pattern=r"^[0-9a-f]{64}$", description="An image or video of the case")
    subject_kind: SubjectKind | None = Field(
        default=None, description="Taken from the evidence item when left out (a keyframe is `frame`)"
    )
    title: str = Field(default="", max_length=300)
    mode: Mode = Field(
        default="autopilot", description="Autopilot runs to a shortlist for you to verify (13 §4)"
    )
    budget: Budget | None = Field(default=None, description="Defaults from HEIMDALL_GEOINT__*")


class InvestigationPatch(BaseModel):
    model_config = ConfigDict(extra="forbid")
    title: str | None = Field(default=None, min_length=1, max_length=300)
    mode: Mode | None = None
    budget: Budget | None = None
    status: Literal["open", "closed"] | None = Field(
        default=None, description="Close, or reopen a closed one (it comes back confirmed if it was)"
    )


class InvestigationPage(BaseModel):
    items: list[InvestigationView]


class StepPage(BaseModel):
    items: list[StepView]


class ClueDecision(BaseModel):
    """Accept or reject a clue; the optional fields correct it first."""

    model_config = ConfigDict(extra="forbid")
    status: Literal["accepted", "rejected"]
    type: ClueType | None = None
    value: dict[str, Any] | None = None
    summary: str | None = Field(default=None, max_length=500)
    bbox: Bbox | None = None
    confidence: float | None = Field(default=None, ge=0, le=1)
    constraints: list[Constraint] | None = Field(default=None, max_length=20)


class CandidateConfirm(BaseModel):
    model_config = ConfigDict(extra="forbid")
    evidence_sha256: str | None = Field(
        default=None,
        pattern=r"^[0-9a-f]{64}$",
        description="The verification bundle (or other evidence) the location cites; defaults to the subject",
    )
    accuracy_m: float | None = Field(default=None, gt=0, le=5_000_000)
    label: str | None = Field(default=None, max_length=300)


class CandidateReject(BaseModel):
    model_config = ConfigDict(extra="forbid")
    reason: str = Field(default="", max_length=2000)


class SpaceOut(BaseModel):
    solver: SolverSummary
    geometry: dict[str, Any] | None = Field(
        description="The candidate space as a GeoJSON MultiPolygon (no polygons when nothing is left); "
        "null while no constraint narrows it"
    )


class FeedbackIn(BaseModel):
    model_config = ConfigDict(extra="forbid")
    text: str = Field(min_length=1, max_length=4000)


def _problem(exc: GeointError) -> Problem:
    return Problem(exc.status, exc.detail)


def _agent(state: AppState) -> AgentRuntime:
    return AgentRuntime(state.db, state.redis, state.enqueuer, state.registry, state.settings)


@router.post("/cases/{case_id}/geoint/investigations", response_model=InvestigationView, status_code=201)
async def create_investigation(
    case_id: str, body: InvestigationIn, s: DbSession, state: State
) -> InvestigationView:
    cfg = state.settings.geoint
    default = Budget(
        max_rounds=cfg.max_rounds, max_tool_calls=cfg.max_tool_calls, max_input_tokens=cfg.max_input_tokens
    )
    try:
        inv = await service.create_investigation(
            s,
            case_id=case_id,
            subject_sha256=body.subject_sha256,
            subject_kind=body.subject_kind,
            title=body.title,
            mode=body.mode,
            budget=body.budget,
            default_budget=default,
        )
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.investigation_view(inv)


@router.get("/cases/{case_id}/geoint/investigations", response_model=InvestigationPage)
async def list_investigations(
    case_id: str,
    s: DbSession,
    subject_sha256: Annotated[str | None, Query(pattern=r"^[0-9a-f]{64}$")] = None,
) -> InvestigationPage:
    """The case's investigations, most recently changed first; with `subject_sha256`, only those on it."""
    try:
        rows = await service.list_investigations(s, case_id, subject_sha256=subject_sha256)
    except GeointError as exc:
        raise _problem(exc) from exc
    return InvestigationPage(items=[service.investigation_view(i) for i in rows])


@router.get("/geoint/investigations/{investigation_id}", response_model=GeointState)
async def get_investigation(
    investigation_id: str, s: DbSession, max_steps: Annotated[int, Query(ge=0, le=1000)] = 200
) -> GeointState:
    """The investigation with all its clues and candidates and its newest `max_steps` steps."""
    try:
        return await service.read_state(s, investigation_id, max_steps=max_steps)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.patch("/geoint/investigations/{investigation_id}", response_model=InvestigationView)
async def update_investigation(
    investigation_id: str, body: InvestigationPatch, state: State
) -> InvestigationView:
    """Rename, switch mode, change the budget, close or reopen. Closing stops the agent: its jobs in
    flight are cancelled."""
    try:
        async with state.db.session() as s, s.begin():
            inv = await service.update_investigation(
                s, investigation_id, body.model_dump(exclude_unset=True, exclude_none=True)
            )
            view = service.investigation_view(inv)
        if view.status == "closed" and view.agent.phase != "idle":
            await _agent(state).advance(investigation_id)
            async with state.db.session() as s:
                view = service.investigation_view(await service.get_investigation(s, investigation_id))
    except GeointError as exc:
        raise _problem(exc) from exc
    return view


@router.get("/geoint/investigations/{investigation_id}/steps", response_model=StepPage)
async def list_steps(
    investigation_id: str,
    s: DbSession,
    after_seq: Annotated[int, Query(ge=0)] = 0,
    limit: Annotated[int, Query(ge=1, le=1000)] = 200,
) -> StepPage:
    """The trail, oldest first, from the step after `after_seq`."""
    try:
        await service.get_investigation(s, investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc
    rows = await service.list_steps(s, investigation_id, after_seq=after_seq, limit=limit)
    return StepPage(items=[service.step_view(st) for st in rows])


@router.get("/geoint/investigations/{investigation_id}/space", response_model=SpaceOut)
async def get_space(investigation_id: str, s: DbSession) -> SpaceOut:
    """The solver's current pass with the candidate space drawn (13 §4.1, GEO-012): what is left of
    the world once every enforced constraint is applied, generalised for the map."""
    try:
        summary, geometry = await service.candidate_space(s, investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc
    return SpaceOut(solver=summary, geometry=geometry)


@router.post("/geoint/investigations/{investigation_id}/feedback", response_model=StepView, status_code=201)
async def add_feedback(investigation_id: str, body: FeedbackIn, s: DbSession) -> StepView:
    """A sentence for the agent's next round, kept in the trail."""
    try:
        return service.step_view(await service.add_feedback(s, investigation_id, body.text))
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post("/geoint/investigations/{investigation_id}/clues", response_model=ClueView, status_code=201)
async def add_clue(investigation_id: str, body: ClueIn, s: DbSession) -> ClueView:
    """The operator's own clue; it is accepted as it is added."""
    try:
        [clue] = await service.add_clues(s, investigation_id, [body], OPERATOR_WRITER)
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.clue_view(clue)


@router.post("/geoint/clues/{clue_id}/decide", response_model=ClueView)
async def decide_clue(clue_id: str, body: ClueDecision, s: DbSession) -> ClueView:
    edits = body.model_dump(exclude={"status"}, exclude_unset=True, exclude_none=True)
    try:
        clue = await service.decide_clue(s, clue_id, status=body.status, edits=edits or None)
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.clue_view(clue)


@router.post(
    "/geoint/investigations/{investigation_id}/candidates", response_model=CandidateView, status_code=201
)
async def add_candidate(investigation_id: str, body: CandidateIn, s: DbSession) -> CandidateView:
    """The operator's own candidate: a point (with `radius_m`) or an area, as GeoJSON."""
    try:
        [cand] = await service.add_candidates(s, investigation_id, [body], OPERATOR_WRITER)
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.candidate_view(cand)


@router.post("/geoint/candidates/{candidate_id}/confirm", response_model=CandidateView)
async def confirm_candidate(candidate_id: str, body: CandidateConfirm, state: State) -> CandidateView:
    """Confirm a location: it enters the graph as an `HdGeolocation` of the subject's media entity
    (`entity_id`), citing `evidence_sha256` or the subject (GEO-012). The agent stops: its jobs in
    flight are cancelled."""
    try:
        async with state.db.session() as s, s.begin():
            cand = await service.confirm_candidate(
                s,
                candidate_id,
                evidence_sha256=body.evidence_sha256,
                accuracy_m=body.accuracy_m,
                label=body.label,
            )
            view = service.candidate_view(cand)
        await _agent(state).advance(view.investigation_id)  # does nothing unless the agent was running
    except GeointError as exc:
        raise _problem(exc) from exc
    return view


@router.post("/geoint/candidates/{candidate_id}/reject", response_model=CandidateView)
async def reject_candidate(candidate_id: str, body: CandidateReject, s: DbSession) -> CandidateView:
    try:
        cand = await service.reject_candidate(s, candidate_id, reason=body.reason)
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.candidate_view(cand)


# ---------- the agent (GEO-011, GEO-014; 13 §4, §6) ----------


@router.post("/geoint/investigations/{investigation_id}/run", response_model=InvestigationView)
async def run_agent(investigation_id: str, state: State) -> InvestigationView:
    """Start the agent in the investigation's mode: on autopilot it runs rounds and tool calls on
    its own until it has a shortlist, a budget limit is reached or it needs you; in step mode it
    runs one round. Follow `agent.round_job_id` and the running calls' jobs for progress. 409 when
    it is already running, a budget is used up, or AI is off for the case."""
    try:
        return await _agent(state).start(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post("/geoint/investigations/{investigation_id}/next", response_model=InvestigationView)
async def next_round(investigation_id: str, state: State) -> InvestigationView:
    """Run exactly one more round, then wait, whatever the mode. Calls held for the outside-tool
    approval are dropped (their result says so)."""
    try:
        return await _agent(state).next_round(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post("/geoint/investigations/{investigation_id}/pause", response_model=InvestigationView)
async def pause_agent(investigation_id: str, state: State) -> InvestigationView:
    """Start nothing new; jobs in flight finish and their results are kept."""
    try:
        return await _agent(state).pause(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post("/geoint/investigations/{investigation_id}/resume", response_model=InvestigationView)
async def resume_agent(investigation_id: str, state: State) -> InvestigationView:
    """Carry on after a pause or a wait, in the investigation's mode. Resuming while calls are held
    for the outside-tool approval goes on without outside tools."""
    try:
        return await _agent(state).resume(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post("/geoint/investigations/{investigation_id}/cancel", response_model=InvestigationView)
async def cancel_agent(investigation_id: str, state: State) -> InvestigationView:
    """Stop now: the round and tool jobs in flight are cancelled (within 10 s, CORE-005) and the
    investigation is `open` again."""
    try:
        return await _agent(state).cancel(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post(
    "/geoint/investigations/{investigation_id}/outside-tools/allow", response_model=InvestigationView
)
async def allow_outside_tools(investigation_id: str, state: State) -> InvestigationView:
    """The one approval per investigation for tools that leave a trace outside the machine (13 §6):
    held calls start, and later ones run without asking. 409 when the case's noisy actions are off."""
    try:
        return await _agent(state).allow_outside_tools(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.post(
    "/geoint/investigations/{investigation_id}/outside-tools/withdraw", response_model=InvestigationView
)
async def withdraw_outside_tools(investigation_id: str, state: State) -> InvestigationView:
    """Take the approval back: outside tool jobs in flight are cancelled and the next outside call
    waits for you again."""
    try:
        return await _agent(state).withdraw_outside_tools(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc


@router.get("/geoint/investigations/{investigation_id}/tools", response_model=ToolBox)
async def agent_tools(investigation_id: str, state: State) -> ToolBox:
    """What the agent is offered now: the installed tools that are on, each with whether it runs
    without asking, and what is left of the budget."""
    try:
        return await _agent(state).tools(investigation_id)
    except GeointError as exc:
        raise _problem(exc) from exc
