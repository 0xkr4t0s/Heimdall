from __future__ import annotations

from datetime import datetime
from typing import Literal

from fastapi import APIRouter, Response
from pydantic import BaseModel, ConfigDict, Field

from heimdall.api.deps import DbSession, RequireOperator
from heimdall.api.problems import Problem
from heimdall.cases import service
from heimdall.cases.service import CaseError

router = APIRouter(tags=["cases"], dependencies=[RequireOperator])


LlmPolicy = Literal["hosted", "local_only", "disabled"]
LLM_POLICY_DOC = (
    "Which LLM may see this case's material: hosted (Claude API), local_only (Ollama) or disabled"
)


class CaseIn(BaseModel):
    title: str = Field(min_length=1, max_length=300)
    description: str = Field(default="", max_length=20000)
    tags: list[str] = Field(default_factory=list, max_length=50)
    llm_policy: LlmPolicy = Field(default="hosted", description=LLM_POLICY_DOC)


class CasePatch(BaseModel):
    title: str | None = Field(default=None, min_length=1, max_length=300)
    description: str | None = Field(default=None, max_length=20000)
    tags: list[str] | None = Field(default=None, max_length=50)
    status: Literal["open", "archived"] | None = None
    noisy_actions: bool | None = Field(
        default=None, description="Allow actions visible to third parties, e.g. archive submissions (06 §4)"
    )
    llm_policy: LlmPolicy | None = Field(default=None, description=LLM_POLICY_DOC)


class CaseOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    title: str
    description: str
    tags: list[str]
    status: str
    noisy_actions: bool
    llm_policy: LlmPolicy
    created_at: datetime
    updated_at: datetime


class CasePage(BaseModel):
    items: list[CaseOut]
    next_cursor: str | None = None


class NoteIn(BaseModel):
    body_md: str = Field(min_length=1, max_length=200000)
    entity_id: str | None = None


class NotePatch(BaseModel):
    body_md: str = Field(min_length=1, max_length=200000)


class NoteOut(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: str
    case_id: str
    entity_id: str | None
    body_md: str
    created_at: datetime
    updated_at: datetime


class NotePage(BaseModel):
    items: list[NoteOut]
    next_cursor: str | None = None


def _problem(exc: CaseError) -> Problem:
    return Problem(exc.status, exc.detail)


@router.get("/cases", response_model=CasePage)
async def list_cases(s: DbSession, status: Literal["open", "archived"] | None = None) -> CasePage:
    return CasePage(items=[CaseOut.model_validate(c) for c in await service.list_cases(s, status=status)])


@router.post("/cases", response_model=CaseOut, status_code=201)
async def create_case(body: CaseIn, s: DbSession) -> CaseOut:
    return CaseOut.model_validate(
        await service.create_case(
            s, title=body.title, description=body.description, tags=body.tags, llm_policy=body.llm_policy
        )
    )


@router.get("/cases/{case_id}", response_model=CaseOut)
async def get_case(case_id: str, s: DbSession) -> CaseOut:
    try:
        return CaseOut.model_validate(await service.get_case(s, case_id))
    except CaseError as exc:
        raise _problem(exc) from exc


@router.patch("/cases/{case_id}", response_model=CaseOut)
async def update_case(case_id: str, body: CasePatch, s: DbSession) -> CaseOut:
    try:
        return CaseOut.model_validate(
            await service.update_case(s, case_id, body.model_dump(exclude_unset=True))
        )
    except CaseError as exc:
        raise _problem(exc) from exc


@router.delete("/cases/{case_id}", status_code=204)
async def delete_case(case_id: str, s: DbSession) -> Response:
    try:
        await service.delete_case(s, case_id)
    except CaseError as exc:
        raise _problem(exc) from exc
    return Response(status_code=204)


@router.get("/cases/{case_id}/notes", response_model=NotePage)
async def list_notes(case_id: str, s: DbSession, entity_id: str | None = None) -> NotePage:
    """The case's notes; with `entity_id`, only the notes on that entity (CORE-010)."""
    try:
        notes = await service.list_notes(s, case_id, entity_id=entity_id)
        return NotePage(items=[NoteOut.model_validate(n) for n in notes])
    except CaseError as exc:
        raise _problem(exc) from exc


@router.post("/cases/{case_id}/notes", response_model=NoteOut, status_code=201)
async def create_note(case_id: str, body: NoteIn, s: DbSession) -> NoteOut:
    try:
        return NoteOut.model_validate(
            await service.create_note(s, case_id, body_md=body.body_md, entity_id=body.entity_id)
        )
    except CaseError as exc:
        raise _problem(exc) from exc


@router.patch("/notes/{note_id}", response_model=NoteOut)
async def update_note(note_id: str, body: NotePatch, s: DbSession) -> NoteOut:
    try:
        return NoteOut.model_validate(await service.update_note(s, note_id, body_md=body.body_md))
    except CaseError as exc:
        raise _problem(exc) from exc


@router.delete("/notes/{note_id}", status_code=204)
async def delete_note(note_id: str, s: DbSession) -> Response:
    try:
        await service.delete_note(s, note_id)
    except CaseError as exc:
        raise _problem(exc) from exc
    return Response(status_code=204)
