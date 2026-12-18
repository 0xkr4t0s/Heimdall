"""Geolocation investigations (GEO-010, 13 §3, §7): open one on an image, keyframe or video, read
its clues, candidates and trail, and make the operator's decisions. The agent's rounds (MG.7) write
through `ctx.geoint`; everything here acts as the operator."""

from __future__ import annotations

from typing import Annotated, Any, Literal

from fastapi import APIRouter, Query
from pydantic import BaseModel, ConfigDict, Field

from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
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
)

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
    investigation_id: str, body: InvestigationPatch, s: DbSession
) -> InvestigationView:
    try:
        inv = await service.update_investigation(
            s, investigation_id, body.model_dump(exclude_unset=True, exclude_none=True)
        )
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.investigation_view(inv)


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
async def confirm_candidate(candidate_id: str, body: CandidateConfirm, s: DbSession) -> CandidateView:
    """Confirm a location: it enters the graph as an `HdGeolocation` of the subject's media entity
    (`entity_id`), citing `evidence_sha256` or the subject (GEO-012)."""
    try:
        cand = await service.confirm_candidate(
            s,
            candidate_id,
            evidence_sha256=body.evidence_sha256,
            accuracy_m=body.accuracy_m,
            label=body.label,
        )
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.candidate_view(cand)


@router.post("/geoint/candidates/{candidate_id}/reject", response_model=CandidateView)
async def reject_candidate(candidate_id: str, body: CandidateReject, s: DbSession) -> CandidateView:
    try:
        cand = await service.reject_candidate(s, candidate_id, reason=body.reason)
    except GeointError as exc:
        raise _problem(exc) from exc
    return service.candidate_view(cand)
