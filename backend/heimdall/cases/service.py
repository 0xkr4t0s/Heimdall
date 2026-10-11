"""Cases and notes (CORE-001/002/010). Every change is audited in the same transaction."""

from __future__ import annotations

from typing import Any

from sqlalchemy import select
from sqlalchemy.exc import IntegrityError
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.cases.models import CASE_STATUSES, LLM_POLICIES, Case, Note
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow
from heimdall.graph.models import Entity


class CaseError(Exception):
    def __init__(self, detail: str, *, status: int) -> None:
        super().__init__(detail)
        self.detail = detail
        self.status = status


def _clean_tags(tags: list[str]) -> list[str]:
    return list(dict.fromkeys(t.strip().lower() for t in tags if t.strip()))


def _check_llm_policy(policy: str) -> str:
    if policy not in LLM_POLICIES:
        raise CaseError(f"llm_policy must be one of {', '.join(LLM_POLICIES)}", status=422)
    return policy


async def create_case(
    session: AsyncSession,
    *,
    title: str,
    description: str = "",
    tags: list[str] | None = None,
    llm_policy: str = "hosted",
) -> Case:
    case = Case(
        id=new_id(),
        title=title.strip(),
        description=description,
        tags=_clean_tags(tags or []),
        status="open",
        llm_policy=_check_llm_policy(llm_policy),
    )
    session.add(case)
    await session.flush()
    await audit(
        session,
        actor="operator",
        action="case.create",
        case_id=case.id,
        subject_type="case",
        subject_id=case.id,
        details={"title": case.title, "tags": case.tags, "llm_policy": case.llm_policy},
    )
    await session.refresh(case)
    return case


async def get_case(session: AsyncSession, case_id: str) -> Case:
    case = await session.get(Case, case_id)
    if case is None:
        raise CaseError("case not found", status=404)
    return case


async def update_case(session: AsyncSession, case_id: str, changes: dict[str, Any]) -> Case:
    case = await get_case(session, case_id)
    applied: dict[str, Any] = {}
    if "title" in changes and changes["title"] is not None:
        case.title = str(changes["title"]).strip()
        applied["title"] = case.title
    if "description" in changes and changes["description"] is not None:
        case.description = str(changes["description"])
        applied["description_changed"] = True
    if "tags" in changes and changes["tags"] is not None:
        case.tags = _clean_tags(list(changes["tags"]))
        applied["tags"] = case.tags
    if "noisy_actions" in changes and changes["noisy_actions"] is not None:
        applied["noisy_actions"] = case.noisy_actions = bool(changes["noisy_actions"])
    if "llm_policy" in changes and changes["llm_policy"] is not None:
        applied["llm_policy"] = case.llm_policy = _check_llm_policy(str(changes["llm_policy"]))
    if "status" in changes and changes["status"] is not None:
        status = str(changes["status"])
        if status not in CASE_STATUSES:
            raise CaseError(f"status must be one of {', '.join(CASE_STATUSES)}", status=422)
        applied["status"] = case.status = status
    if not applied:
        return case
    case.updated_at = utcnow()
    action = {"archived": "case.archive", "open": "case.reopen"}.get(
        str(applied.get("status")), "case.update"
    )
    await audit(
        session,
        actor="operator",
        action=action,
        case_id=case.id,
        subject_type="case",
        subject_id=case.id,
        details=applied,
    )
    await session.flush()
    await session.refresh(case)
    return case


async def delete_case(session: AsyncSession, case_id: str) -> None:
    """Hard delete, only for cases with no jobs or evidence. Evidence is immutable and stays on record
    (EVD-007), so the jobs/evidence foreign keys RESTRICT the delete; such cases are archived instead."""
    case = await get_case(session, case_id)
    await audit(
        session,
        actor="operator",
        action="case.delete",
        case_id=case.id,
        subject_type="case",
        subject_id=case.id,
        details={"title": case.title},
    )
    try:
        async with session.begin_nested():
            await session.delete(case)
            await session.flush()
    except IntegrityError as exc:
        raise CaseError("this case has jobs or evidence; archive it instead", status=409) from exc


async def list_cases(session: AsyncSession, *, status: str | None = None) -> list[Case]:
    q = select(Case).order_by(Case.updated_at.desc(), Case.id.desc())
    if status:
        q = q.where(Case.status == status)
    return list((await session.scalars(q)).all())


async def create_note(
    session: AsyncSession, case_id: str, *, body_md: str, entity_id: str | None = None
) -> Note:
    await get_case(session, case_id)
    if entity_id is not None:
        entity = await session.get(Entity, entity_id)
        if entity is None or entity.case_id != case_id:
            raise CaseError("no such entity in this case", status=422)
    note = Note(id=new_id(), case_id=case_id, body_md=body_md, entity_id=entity_id)
    session.add(note)
    await session.flush()
    await audit(
        session,
        actor="operator",
        action="note.create",
        case_id=case_id,
        subject_type="note",
        subject_id=note.id,
        details={"entity_id": entity_id, "length": len(body_md)},
    )
    await session.refresh(note)
    return note


async def update_note(session: AsyncSession, note_id: str, *, body_md: str) -> Note:
    note = await session.get(Note, note_id)
    if note is None:
        raise CaseError("note not found", status=404)
    note.body_md = body_md
    note.updated_at = utcnow()
    await audit(
        session,
        actor="operator",
        action="note.update",
        case_id=note.case_id,
        subject_type="note",
        subject_id=note.id,
        details={"length": len(body_md)},
    )
    await session.flush()
    await session.refresh(note)
    return note


async def delete_note(session: AsyncSession, note_id: str) -> None:
    note = await session.get(Note, note_id)
    if note is None:
        raise CaseError("note not found", status=404)
    await audit(
        session,
        actor="operator",
        action="note.delete",
        case_id=note.case_id,
        subject_type="note",
        subject_id=note.id,
    )
    await session.delete(note)
    await session.flush()


async def list_notes(session: AsyncSession, case_id: str, *, entity_id: str | None = None) -> list[Note]:
    await get_case(session, case_id)
    q = select(Note).where(Note.case_id == case_id)
    if entity_id is not None:
        q = q.where(Note.entity_id == entity_id)
    q = q.order_by(Note.created_at.desc(), Note.id.desc())
    return list((await session.scalars(q)).all())
