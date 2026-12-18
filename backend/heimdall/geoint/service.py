"""Geolocation investigations, clues, candidates and the trail (13 §3, §7; GEO-010).

The API calls these as the operator; `ai` adapters reach them through `ctx.read_geoint` and
`ctx.geoint` (heimdall.jobs.context). Every change is audited in its transaction, and every change
that matters to the investigation adds a step to its trail. Confirming a candidate is the only path
into the graph: an operator-origin `HdGeolocation` (13 §7, GEO-012).

The solver (13 §4.1, `heimdall.geoint.solver`) runs again inside the transaction of every change it
depends on: a clue added or decided, a candidate added or rejected, a tool result that carries
solver input. It rewrites the candidates' rank, score and elimination, and adds a `solver` step when
the outcome changed (`resolve`).
"""

from __future__ import annotations

import asyncio
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from typing import Any

from pydantic import ValidationError
from sqlalchemy import func, select, text
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.audit.service import append as audit
from heimdall.cases.models import Case
from heimdall.core.ids import new_id
from heimdall.core.timeutil import utcnow
from heimdall.evidence.models import EvidenceItem
from heimdall.geoint import solver
from heimdall.geoint.models import Candidate, Clue, Investigation, Step
from heimdall.geoint.types import (
    AgentState,
    Budget,
    CandidateIn,
    CandidateScore,
    CandidateView,
    ClueIn,
    ClueView,
    GeointState,
    InvestigationView,
    SolverFacts,
    SolverSummary,
    StepView,
    Usage,
)
from heimdall.graph.models import Statement
from heimdall.graph.service import GraphError, Source, root_of, write_entity

OPERATOR = "operator"
_OPERATOR_SOURCE = Source(origin="operator", actor=OPERATOR, confidence=1.0)  # 03 §6
_FINAL = ("confirmed", "closed")  # the agent no longer writes to these


class GeointError(Exception):
    def __init__(self, detail: str, *, status: int) -> None:
        super().__init__(detail)
        self.detail = detail
        self.status = status


@dataclass(frozen=True)
class Writer:
    """Who is writing: the operator, or an adapter run (with the model's provenance for `ai`)."""

    actor: str  # operator | adapter:<name>
    run_id: str | None = None
    job_id: str | None = None
    ai_meta: dict[str, Any] | None = None

    @property
    def is_operator(self) -> bool:
        return self.actor == OPERATOR


OPERATOR_WRITER = Writer(actor=OPERATOR)


# ---------- views ----------


def investigation_view(inv: Investigation) -> InvestigationView:
    return InvestigationView(
        id=inv.id,
        case_id=inv.case_id,
        subject_sha256=inv.subject_sha256,
        subject_kind=inv.subject_kind,
        title=inv.title,
        status=inv.status,
        mode=inv.mode,
        budget=dict(inv.budget),
        used=dict(inv.used),
        skills=list(inv.skills),
        agent=AgentState.model_validate(inv.agent or {}),
        created_at=inv.created_at,
        updated_at=inv.updated_at,
    )


def clue_view(c: Clue) -> ClueView:
    return ClueView(
        id=c.id,
        investigation_id=c.investigation_id,
        frame_sha256=c.frame_sha256,
        type=c.type,
        value=dict(c.value),
        summary=c.summary,
        bbox=list(c.bbox) if c.bbox is not None else None,
        origin=c.origin,
        status=c.status,
        confidence=c.confidence,
        constraints=list(c.constraints),
        skill=c.skill,
        run_id=c.run_id,
        evidence_sha256=c.evidence_sha256,
        ai_meta=c.ai_meta,
        created_at=c.created_at,
        decided_at=c.decided_at,
    )


def candidate_view(c: Candidate) -> CandidateView:
    return CandidateView(
        id=c.id,
        investigation_id=c.investigation_id,
        geom=dict(c.geom),
        radius_m=c.radius_m,
        label=c.label,
        reasoning=c.reasoning,
        rank=c.rank,
        score=c.score,
        score_parts=dict(c.score_parts),
        confidence=c.confidence,
        status=c.status,
        eliminated_by=c.eliminated_by,
        supports=list(c.supports),
        contradicts=list(c.contradicts),
        origin=c.origin,
        run_id=c.run_id,
        ai_meta=c.ai_meta,
        entity_id=c.entity_id,
        created_at=c.created_at,
        decided_at=c.decided_at,
    )


def step_view(st: Step) -> StepView:
    return StepView(
        id=st.id,
        investigation_id=st.investigation_id,
        seq=st.seq,
        kind=st.kind,
        payload=dict(st.payload),
        run_id=st.run_id,
        job_id=st.job_id,
        ts=st.ts,
    )


# ---------- helpers ----------


async def _evidence(s: AsyncSession, case_id: str, sha256: str, what: str) -> EvidenceItem:
    item = await s.get(EvidenceItem, (sha256.lower(), case_id))
    if item is None or item.deleted_at is not None:
        raise GeointError(f"{what} {sha256} is not live evidence of this case", status=422)
    return item


async def _audit(
    s: AsyncSession, w: Writer, action: str, inv: Investigation, subject: tuple[str, str], **details: Any
) -> None:
    await audit(
        s,
        actor=w.actor,
        action=action,
        case_id=inv.case_id,
        subject_type=subject[0],
        subject_id=subject[1],
        details={"investigation_id": inv.id, **({"run_id": w.run_id} if w.run_id else {}), **details},
    )


async def locked(s: AsyncSession, investigation_id: str) -> Investigation:
    """The investigation, row-locked until the transaction ends, so steps get gapless `seq`s and the
    agent runtime (heimdall.jobs.agent) changes its state one transaction at a time."""
    inv = await s.scalar(
        select(Investigation)
        .where(Investigation.id == investigation_id)
        .with_for_update()
        .execution_options(populate_existing=True)
    )
    if inv is None:
        raise GeointError("investigation not found", status=404)
    return inv


_locked = locked


def _writable(inv: Investigation, w: Writer) -> None:
    if inv.status == "closed":
        raise GeointError("the investigation is closed; reopen it first", status=409)
    if not w.is_operator and inv.status in _FINAL:
        raise GeointError(f"the investigation is {inv.status}; the agent can't change it", status=409)


async def add_step(
    s: AsyncSession,
    inv: Investigation,
    kind: str,
    payload: dict[str, Any],
    *,
    run_id: str | None = None,
    job_id: str | None = None,
) -> Step:
    """Append to the trail. `inv` must come from `_locked` in this transaction. A `tool_result`
    whose payload has a `solver` key (`SolverFacts`: what a tool found that the solver needs)
    makes the solver run again."""
    if kind == "tool_result" and "solver" in payload:
        try:
            SolverFacts.model_validate(payload["solver"])
        except ValidationError as exc:
            raise GeointError(f"tool_result solver input: {exc.errors()[0]['msg']}", status=422) from exc
    seq = await s.scalar(select(func.coalesce(func.max(Step.seq), 0)).where(Step.investigation_id == inv.id))
    step = Step(
        investigation_id=inv.id,
        seq=int(seq or 0) + 1,
        kind=kind,
        payload=payload,
        run_id=run_id,
        job_id=job_id,
    )
    s.add(step)
    inv.updated_at = utcnow()
    await s.flush()
    if kind == "tool_result" and "solver" in payload:
        await resolve(s, inv, run_id=run_id, job_id=job_id)
    return step


async def _clue_ids(s: AsyncSession, investigation_id: str, ids: Iterable[str]) -> None:
    wanted = set(ids)
    if not wanted:
        return
    found = set(
        (
            await s.scalars(
                select(Clue.id).where(Clue.investigation_id == investigation_id, Clue.id.in_(wanted))
            )
        ).all()
    )
    if missing := sorted(wanted - found):
        raise GeointError(f"not clues of this investigation: {', '.join(missing)}", status=422)


# ---------- investigations ----------


async def create_investigation(
    s: AsyncSession,
    *,
    case_id: str,
    subject_sha256: str,
    default_budget: Budget,
    subject_kind: str | None = None,
    title: str = "",
    mode: str = "autopilot",
    budget: Budget | None = None,
) -> Investigation:
    """Open an investigation on an image, a keyframe (`frame`) or a video of the case (GEO-010)."""
    if await s.get(Case, case_id) is None:
        raise GeointError("case not found", status=404)
    item = await _evidence(s, case_id, subject_sha256, "subject")
    if item.mime.startswith("video/"):
        kind = "video"
    elif item.mime.startswith("image/"):
        kind = "frame" if item.adapter == "media_keyframes" else "image"
    else:
        raise GeointError(f"only images and videos can be geolocated, not {item.mime}", status=422)
    if subject_kind is not None and subject_kind != kind and {subject_kind, kind} != {"image", "frame"}:
        raise GeointError(f"the subject is {item.mime}, not a {subject_kind}", status=422)
    inv = Investigation(
        id=new_id(),
        case_id=case_id,
        subject_sha256=item.sha256,
        subject_kind=subject_kind or kind,
        title=title.strip() or (item.original_name or f"{kind} {item.sha256[:12]}"),
        status="open",
        mode=mode,
        budget=(budget or default_budget).model_dump(),
        used=Usage().model_dump(),
        skills=[],
    )
    s.add(inv)
    await s.flush()
    await _audit(
        s,
        OPERATOR_WRITER,
        "geoint.investigation.create",
        inv,
        ("investigation", inv.id),
        subject_sha256=inv.subject_sha256,
        subject_kind=inv.subject_kind,
    )
    await add_step(s, inv, "operator", {"action": "open", "mode": inv.mode, "budget": inv.budget})
    await s.refresh(inv)
    return inv


async def get_investigation(s: AsyncSession, investigation_id: str) -> Investigation:
    inv = await s.get(Investigation, investigation_id)
    if inv is None:
        raise GeointError("investigation not found", status=404)
    return inv


async def list_investigations(
    s: AsyncSession, case_id: str, *, subject_sha256: str | None = None
) -> Sequence[Investigation]:
    if await s.get(Case, case_id) is None:
        raise GeointError("case not found", status=404)
    q = select(Investigation).where(Investigation.case_id == case_id)
    if subject_sha256:
        q = q.where(Investigation.subject_sha256 == subject_sha256.lower())
    return (await s.scalars(q.order_by(Investigation.updated_at.desc(), Investigation.id.desc()))).all()


async def update_investigation(
    s: AsyncSession, investigation_id: str, changes: dict[str, Any]
) -> Investigation:
    """The operator renames, switches mode, changes the budget, closes or reopens."""
    inv = await _locked(s, investigation_id)
    applied: dict[str, Any] = {}
    if changes.get("title") is not None:
        applied["title"] = inv.title = str(changes["title"]).strip()
    if changes.get("mode") is not None and changes["mode"] != inv.mode:
        applied["mode"] = inv.mode = str(changes["mode"])
    if changes.get("budget") is not None:
        applied["budget"] = inv.budget = Budget.model_validate(changes["budget"]).model_dump()
    status = changes.get("status")
    if status is not None and status != inv.status:
        if status == "closed":
            applied["status"] = inv.status = "closed"
        elif status == "open":
            if inv.status != "closed":
                raise GeointError("only a closed investigation can be reopened", status=409)
            confirmed = await s.scalar(
                select(func.count())
                .select_from(Candidate)
                .where(Candidate.investigation_id == inv.id, Candidate.status == "confirmed")
            )
            applied["status"] = inv.status = "confirmed" if confirmed else "open"
        else:
            raise GeointError("the operator can only close or reopen an investigation", status=422)
    if not applied:
        return inv
    await _audit(s, OPERATOR_WRITER, "geoint.investigation.update", inv, ("investigation", inv.id), **applied)
    await add_step(s, inv, "operator", {"action": "update", **applied})
    await s.refresh(inv)
    return inv


async def add_feedback(s: AsyncSession, investigation_id: str, message: str) -> Step:
    """A sentence from the operator for the next round ("left-hand traffic, ignore Europe")."""
    inv = await _locked(s, investigation_id)
    _writable(inv, OPERATOR_WRITER)
    step = await add_step(s, inv, "operator", {"action": "feedback", "text": message})
    await _audit(s, OPERATOR_WRITER, "geoint.feedback", inv, ("investigation", inv.id), step_seq=step.seq)
    return step


async def record_run(
    s: AsyncSession,
    investigation_id: str,
    w: Writer,
    *,
    case_id: str,
    status: str | None = None,
    skills: Sequence[str] | None = None,
    used: Usage | None = None,
) -> Investigation:
    """An adapter run reports progress: `running`/`waiting`/`open`, the skills it loaded, the budget
    it used (added to what was used before)."""
    inv = await _locked(s, investigation_id)
    if inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    _writable(inv, w)
    changed: dict[str, Any] = {}
    if status is not None:
        if status not in ("open", "running", "waiting"):
            raise GeointError("a run may set the status to open, running or waiting", status=422)
        changed["status"] = inv.status = status
    if skills is not None:
        merged = list(dict.fromkeys([*inv.skills, *skills]))
        if merged != list(inv.skills):
            changed["skills"] = inv.skills = merged
    if used is not None:
        before = Usage.model_validate(inv.used or {})
        total = Usage(**{k: getattr(before, k) + v for k, v in used.model_dump().items()})
        inv.used = total.model_dump()
        changed["used"] = inv.used
    if changed:
        inv.updated_at = utcnow()
        await s.flush()
    return inv


async def run_step(
    s: AsyncSession, investigation_id: str, w: Writer, *, case_id: str, kind: str, payload: dict[str, Any]
) -> Step:
    """A trail entry written by an adapter run (a round's reasoning, a tool call or result, a solver pass)."""
    if kind == "operator":
        raise GeointError("only the operator writes operator steps", status=422)
    inv = await _locked(s, investigation_id)
    if inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    _writable(inv, w)
    return await add_step(s, inv, kind, payload, run_id=w.run_id, job_id=w.job_id)


# ---------- clues ----------


async def add_clues(
    s: AsyncSession, investigation_id: str, clues: Sequence[ClueIn], w: Writer, *, case_id: str | None = None
) -> list[Clue]:
    """Operator clues are accepted as they are added; AI clues are proposals (AI-001)."""
    inv = await _locked(s, investigation_id)
    if case_id is not None and inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    _writable(inv, w)
    now = utcnow()
    out: list[Clue] = []
    for c in clues:
        if c.frame_sha256:
            await _evidence(s, inv.case_id, c.frame_sha256, "frame")
        if c.evidence_sha256:
            await _evidence(s, inv.case_id, c.evidence_sha256, "evidence")
        clue = Clue(
            id=new_id(),
            investigation_id=inv.id,
            frame_sha256=c.frame_sha256,
            type=c.type,
            value=c.value,
            summary=c.summary,
            bbox=c.bbox,
            origin="operator" if w.is_operator else "ai",
            status="accepted" if w.is_operator else "proposed",
            confidence=c.confidence,
            constraints=[k.model_dump(mode="json") for k in c.constraints],
            skill=c.skill,
            run_id=w.run_id,
            evidence_sha256=c.evidence_sha256,
            ai_meta=w.ai_meta,
            decided_at=now if w.is_operator else None,
        )
        s.add(clue)
        out.append(clue)
    await s.flush()
    ids = [c.id for c in out]
    await _audit(s, w, "geoint.clue.create", inv, ("investigation", inv.id), clue_ids=ids)
    if w.is_operator:
        await add_step(s, inv, "operator", {"action": "clue.add", "clue_ids": ids})
    await resolve(s, inv, run_id=w.run_id, job_id=w.job_id)
    return out


async def decide_clue(
    s: AsyncSession, clue_id: str, *, status: str, edits: dict[str, Any] | None = None
) -> Clue:
    """The operator accepts or rejects a clue, optionally correcting it (an edited AI clue keeps its
    origin and provenance; the edit is in the trail)."""
    clue = await s.get(Clue, clue_id)
    if clue is None:
        raise GeointError("clue not found", status=404)
    inv = await _locked(s, clue.investigation_id)
    _writable(inv, OPERATOR_WRITER)
    if status not in ("accepted", "rejected"):
        raise GeointError("status must be accepted or rejected", status=422)
    applied: dict[str, Any] = {}
    if edits:
        merged = ClueIn.model_validate(
            {
                "type": clue.type,
                "value": clue.value,
                "summary": clue.summary,
                "bbox": clue.bbox,
                "confidence": clue.confidence,
                "constraints": clue.constraints,
                "skill": clue.skill,
                **edits,
            }
        )
        for field in edits:
            new = getattr(merged, field)
            if field == "constraints":
                new = [k.model_dump(mode="json") for k in merged.constraints]
            setattr(clue, field, new)
            applied[field] = new
    clue.status = status
    clue.decided_at = utcnow()
    await s.flush()
    await _audit(
        s, OPERATOR_WRITER, f"geoint.clue.{status[:-2]}", inv, ("clue", clue.id), edited=sorted(applied)
    )
    await add_step(
        s,
        inv,
        "operator",
        {"action": f"clue.{status[:-2]}", "clue_id": clue.id, **({"edits": applied} if applied else {})},
    )
    await resolve(s, inv)
    await s.refresh(clue)
    return clue


# ---------- candidates ----------


async def add_candidates(
    s: AsyncSession,
    investigation_id: str,
    candidates: Sequence[CandidateIn],
    w: Writer,
    *,
    case_id: str | None = None,
    origin: str | None = None,
) -> list[Candidate]:
    inv = await _locked(s, investigation_id)
    if case_id is not None and inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    _writable(inv, w)
    out: list[Candidate] = []
    for c in candidates:
        await _clue_ids(s, inv.id, [*c.supports, *c.contradicts])
        cand = Candidate(
            id=new_id(),
            investigation_id=inv.id,
            geom=c.geom.model_dump(),
            radius_m=c.radius_m,
            label=c.label,
            reasoning=c.reasoning,
            confidence=c.confidence,
            score_parts={},
            status="proposed",
            supports=list(dict.fromkeys(c.supports)),
            contradicts=list(dict.fromkeys(c.contradicts)),
            origin=origin or ("operator" if w.is_operator else "ai"),
            run_id=w.run_id,
            ai_meta=w.ai_meta,
        )
        s.add(cand)
        out.append(cand)
    await s.flush()
    ids = [c.id for c in out]
    await _audit(s, w, "geoint.candidate.create", inv, ("investigation", inv.id), candidate_ids=ids)
    if w.is_operator:
        await add_step(s, inv, "operator", {"action": "candidate.add", "candidate_ids": ids})
    await resolve(s, inv, run_id=w.run_id, job_id=w.job_id)
    for cand in out:
        await s.refresh(cand)
    return out


async def score_candidates(
    s: AsyncSession, investigation_id: str, scores: Sequence[CandidateScore], w: Writer, *, case_id: str
) -> list[Candidate]:
    """Scores written by an adapter run: rank and score breakdown per candidate, or elimination
    with the reason. Confirmed and rejected candidates are the operator's and stay as they are; a
    candidate eliminated before and no longer ruled out comes back as `proposed`. The solver owns
    these fields (`resolve`): its next pass overwrites what is written here."""
    inv = await _locked(s, investigation_id)
    if inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    _writable(inv, w)
    by_id = {sc.id: sc for sc in scores}
    rows = (
        await s.scalars(
            select(Candidate).where(Candidate.investigation_id == inv.id, Candidate.id.in_(by_id))
        )
    ).all()
    if missing := sorted(set(by_id) - {c.id for c in rows}):
        raise GeointError(f"not candidates of this investigation: {', '.join(missing)}", status=422)
    for cand in rows:
        if cand.status in ("confirmed", "rejected"):
            cand.rank = None  # out of the ranking; its score stays as it was when decided
            continue
        sc = by_id[cand.id]
        cand.rank, cand.score, cand.score_parts = sc.rank, sc.score, dict(sc.score_parts)
        cand.eliminated_by = sc.eliminated_by
        cand.status = "eliminated" if sc.eliminated_by else "proposed"
    await s.flush()
    return list(rows)


async def _point_and_radius(s: AsyncSession, cand: Candidate) -> tuple[float, float, float | None]:
    """Latitude, longitude and accuracy of a candidate: the point and its radius, or an area's
    centroid and the distance from it to the area's farthest point (metres, on the spheroid)."""
    row = (
        await s.execute(
            text(
                """
                SELECT ST_Y(c), ST_X(c),
                       CASE WHEN GeometryType(g) = 'POINT' THEN NULL
                            ELSE ST_Distance(c::geography, ST_EndPoint(ST_LongestLine(c, g))::geography) END
                FROM (SELECT geom AS g, ST_Centroid(geom) AS c FROM geoint.candidate WHERE id = :id) x
                """
            ),
            {"id": cand.id},
        )
    ).one()
    lat, lon, spread = float(row[0]), float(row[1]), row[2]
    return lat, lon, cand.radius_m if spread is None else max(float(spread), cand.radius_m or 0.0)


def _num(x: float, places: int) -> str:
    return f"{x:.{places}f}".rstrip("0").rstrip(".")


async def _media_entity(s: AsyncSession, inv: Investigation, item: EvidenceItem) -> str:
    """The graph entity of the subject (its `contentHash` is the subject's SHA-256), created as the
    operator's `Image`/`Video` if the case has none yet."""
    found = await s.scalar(
        select(Statement.entity_id)
        .where(
            Statement.case_id == inv.case_id,
            Statement.prop == "contentHash",
            Statement.value == item.sha256,
            Statement.retracted_at.is_(None),
        )
        .order_by(Statement.id)
        .limit(1)
    )
    if found is not None:
        return await root_of(s, found)
    schema = "Video" if inv.subject_kind == "video" else "Image"
    props: dict[str, Any] = {"contentHash": item.sha256, "mimeType": item.mime}
    if item.original_name:
        props["fileName"] = item.original_name
    source = Source(origin="operator", actor=OPERATOR, confidence=1.0, evidence_sha256=item.sha256)
    written = await write_entity(s, case_id=inv.case_id, schema=schema, props=props, source=source)
    return written.entity.id


async def confirm_candidate(
    s: AsyncSession,
    candidate_id: str,
    *,
    evidence_sha256: str | None = None,
    accuracy_m: float | None = None,
    label: str | None = None,
) -> Candidate:
    """The operator confirms a location: it enters the graph as an operator `HdGeolocation`
    (subject → the media entity) citing `evidence_sha256` (the verification bundle, MG.8) or the
    subject itself, and the investigation becomes `confirmed` (13 §7, GEO-012)."""
    cand = await s.get(Candidate, candidate_id)
    if cand is None:
        raise GeointError("candidate not found", status=404)
    inv = await _locked(s, cand.investigation_id)
    _writable(inv, OPERATOR_WRITER)
    if cand.status == "confirmed":
        raise GeointError("the candidate is already confirmed", status=409)
    subject = await _evidence(s, inv.case_id, inv.subject_sha256, "subject")
    cited = (await _evidence(s, inv.case_id, evidence_sha256, "evidence")).sha256 if evidence_sha256 else None
    lat, lon, radius = await _point_and_radius(s, cand)
    accuracy = accuracy_m if accuracy_m is not None else radius
    media_id = await _media_entity(s, inv, subject)
    now = utcnow()
    name = (label or cand.label).strip() or f"{lat:.5f}, {lon:.5f}"
    ai_involved = cand.origin != "operator" or bool(
        await s.scalar(
            select(func.count()).select_from(Clue).where(Clue.investigation_id == inv.id, Clue.origin == "ai")
        )
    )
    props: dict[str, Any] = {
        "name": name,
        "subject": media_id,
        "latitude": _num(lat, 7),
        "longitude": _num(lon, 7),
        "method": "agent-assisted" if ai_involved else "manual",
        "investigation": inv.id,
        "confirmedAt": now.isoformat(timespec="seconds"),
    }
    if accuracy is not None:
        props["accuracyM"] = _num(accuracy, 1)
    source = Source(
        origin="operator", actor=OPERATOR, confidence=1.0, evidence_sha256=cited or subject.sha256
    )
    try:
        written = await write_entity(
            s, case_id=inv.case_id, schema="HdGeolocation", props=props, source=source
        )
    except GraphError as exc:
        raise GeointError(exc.detail, status=exc.status) from exc
    cand.status = "confirmed"
    cand.decided_at = now
    cand.entity_id = written.entity.id
    cand.eliminated_by = None
    if label is not None:
        cand.label = label.strip()
    inv.status = "confirmed"
    await s.flush()
    await _audit(
        s,
        OPERATOR_WRITER,
        "geoint.candidate.confirm",
        inv,
        ("candidate", cand.id),
        entity_id=written.entity.id,
        latitude=props["latitude"],
        longitude=props["longitude"],
        evidence_sha256=source.evidence_sha256,
    )
    await add_step(
        s,
        inv,
        "operator",
        {
            "action": "candidate.confirm",
            "candidate_id": cand.id,
            "entity_id": written.entity.id,
            "latitude": lat,
            "longitude": lon,
            "accuracy_m": accuracy,
            "evidence_sha256": source.evidence_sha256,
        },
    )
    await s.refresh(cand)
    return cand


async def reject_candidate(s: AsyncSession, candidate_id: str, *, reason: str = "") -> Candidate:
    cand = await s.get(Candidate, candidate_id)
    if cand is None:
        raise GeointError("candidate not found", status=404)
    inv = await _locked(s, cand.investigation_id)
    _writable(inv, OPERATOR_WRITER)
    if cand.status == "confirmed":
        raise GeointError("a confirmed location is in the graph; retract its statements there", status=409)
    cand.status = "rejected"
    cand.decided_at = utcnow()
    await s.flush()
    await _audit(s, OPERATOR_WRITER, "geoint.candidate.reject", inv, ("candidate", cand.id), reason=reason)
    await add_step(
        s,
        inv,
        "operator",
        {"action": "candidate.reject", "candidate_id": cand.id, **({"reason": reason} if reason else {})},
    )
    await resolve(s, inv)
    await s.refresh(cand)
    return cand


# ---------- solver (13 §4.1, GEO-012) ----------


async def _solver_facts(s: AsyncSession, investigation_id: str) -> SolverFacts | None:
    """Solver input from the trail: the `solver` key of every `tool_result` step, oldest first."""
    payloads = (
        await s.scalars(
            select(Step.payload["solver"])
            .where(
                Step.investigation_id == investigation_id,
                Step.kind == "tool_result",
                func.jsonb_exists(Step.payload, "solver"),
            )
            .order_by(Step.seq)
        )
    ).all()
    hits = [h for payload in payloads for h in SolverFacts.model_validate(payload).near_feature]
    return SolverFacts(near_feature=hits[-50:]) if hits else None


async def _solve(s: AsyncSession, inv: Investigation) -> tuple[solver.Solution, list[Candidate]]:
    clues = (
        await s.scalars(
            select(Clue).where(Clue.investigation_id == inv.id).order_by(Clue.created_at, Clue.id)
        )
    ).all()
    cands = list(
        (
            await s.scalars(
                select(Candidate)
                .where(Candidate.investigation_id == inv.id)
                .order_by(Candidate.created_at, Candidate.id)
            )
        ).all()
    )
    facts = await _solver_facts(s, inv.id)
    # Geometry work off the event loop; the layers load on the first call of the process.
    solution = await asyncio.to_thread(
        solver.solve, [clue_view(c) for c in clues], [candidate_view(c) for c in cands], facts=facts
    )
    return solution, cands


async def resolve(
    s: AsyncSession, inv: Investigation, *, run_id: str | None = None, job_id: str | None = None
) -> SolverSummary:
    """Run the solver over the investigation as it stands in this transaction and write the
    outcome: each candidate's rank, score, score parts and elimination (confirmed and rejected
    candidates are the operator's: they keep their score and leave the ranking), and a `solver`
    step when the outcome differs from the last one. `inv` must come from `_locked`."""
    solution, cands = await _solve(s, inv)
    by_id = {sc.id: sc for sc in solution.scores}
    eliminated: list[str] = []
    restored: list[str] = []
    for cand in cands:
        if cand.status in ("confirmed", "rejected"):
            cand.rank = None  # out of the ranking; its score stays as it was when decided
            continue
        sc = by_id[cand.id]
        cand.rank, cand.score, cand.score_parts = sc.rank, sc.score, dict(sc.score_parts)
        cand.eliminated_by = sc.eliminated_by
        status = "eliminated" if sc.eliminated_by else "proposed"
        if status != cand.status:
            (eliminated if status == "eliminated" else restored).append(cand.id)
            cand.status = status
    summary = solution.summary.model_copy(update={"newly_eliminated": eliminated, "restored": restored})
    last = await s.scalar(
        select(Step.payload["digest"].astext)
        .where(Step.investigation_id == inv.id, Step.kind == "solver")
        .order_by(Step.seq.desc())
        .limit(1)
    )
    nothing_yet = last is None and not summary.constraints and summary.candidates == 0
    if last != summary.digest and not nothing_yet:
        await add_step(s, inv, "solver", summary.model_dump(mode="json"), run_id=run_id, job_id=job_id)
    else:
        await s.flush()
    return summary


async def candidate_space(
    s: AsyncSession, investigation_id: str
) -> tuple[SolverSummary, dict[str, Any] | None]:
    """The solver's current pass and the candidate space as a GeoJSON MultiPolygon (None while
    nothing narrows it). Read-only: it computes from the stored clues and candidates."""
    inv = await get_investigation(s, investigation_id)
    solution, _ = await _solve(s, inv)
    geometry = await asyncio.to_thread(solution.space_geojson)
    return solution.summary, geometry


# ---------- reads ----------


async def list_steps(
    s: AsyncSession, investigation_id: str, *, after_seq: int = 0, limit: int = 200
) -> Sequence[Step]:
    return (
        await s.scalars(
            select(Step)
            .where(Step.investigation_id == investigation_id, Step.seq > after_seq)
            .order_by(Step.seq)
            .limit(limit)
        )
    ).all()


async def read_state(
    s: AsyncSession, investigation_id: str, *, case_id: str | None = None, max_steps: int = 200
) -> GeointState:
    """The investigation with all its clues and candidates and its newest `max_steps` steps."""
    inv = await get_investigation(s, investigation_id)
    if case_id is not None and inv.case_id != case_id:
        raise GeointError("investigation not found", status=404)
    clues = (
        await s.scalars(
            select(Clue).where(Clue.investigation_id == inv.id).order_by(Clue.created_at, Clue.id)
        )
    ).all()
    cands = (
        await s.scalars(
            select(Candidate)
            .where(Candidate.investigation_id == inv.id)
            .order_by(Candidate.created_at, Candidate.id)
        )
    ).all()
    total = int(
        await s.scalar(select(func.count()).select_from(Step).where(Step.investigation_id == inv.id)) or 0
    )
    newest = (
        await s.scalars(
            select(Step).where(Step.investigation_id == inv.id).order_by(Step.seq.desc()).limit(max_steps)
        )
    ).all()
    solved = await s.scalar(
        select(Step.payload)
        .where(Step.investigation_id == inv.id, Step.kind == "solver")
        .order_by(Step.seq.desc())
        .limit(1)
    )
    return GeointState(
        investigation=investigation_view(inv),
        clues=[clue_view(c) for c in clues],
        candidates=[candidate_view(c) for c in cands],
        steps=[step_view(st) for st in reversed(newest)],
        steps_total=total,
        solver=SolverSummary.model_validate(solved) if solved else None,
    )
