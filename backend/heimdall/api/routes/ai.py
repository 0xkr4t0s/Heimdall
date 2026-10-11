"""AI: provider status for Settings (AI-006; never a key's value, NFR-008), entity extraction and
the proposals queue (AI-001, AI-002)."""

from __future__ import annotations

from datetime import datetime
from typing import Any

from fastapi import APIRouter, Query
from pydantic import BaseModel, ConfigDict, Field, model_validator

from heimdall.ai.policy import DEFAULT_POLICY, LLM_POLICIES
from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.api.routes.graph import EntityDetail, entity_detail
from heimdall.api.routes.jobs import JobAccepted
from heimdall.cases.models import Case, Note
from heimdall.evidence import service as evidence
from heimdall.evidence.models import EvidenceItem
from heimdall.graph import proposals
from heimdall.graph.service import GraphError
from heimdall.jobs import service as jobs
from heimdall.jobs.service import JobRequestError

router = APIRouter(tags=["ai"], dependencies=[RequireOperator])


class HostedProviderStatus(BaseModel):
    configured: bool
    api_key_set: bool
    model: str
    effort: str
    route: str
    route_known: bool


class LocalProviderStatus(BaseModel):
    configured: bool
    url_set: bool
    model: str
    embed_model: str


class AiStatus(BaseModel):
    hosted: HostedProviderStatus
    local: LocalProviderStatus
    policies: list[str]
    default_policy: str


@router.get("/ai/status", response_model=AiStatus)
async def get_ai_status(state: State) -> AiStatus:
    """Which LLM providers are configured (ADR-0010). Nothing is contacted."""
    ai = state.settings.ai
    key_set = bool(ai.anthropic_api_key and ai.anthropic_api_key.get_secret_value())
    route_known = ai.route in state.settings.egress_routes
    return AiStatus(
        hosted=HostedProviderStatus(
            configured=key_set and route_known,
            api_key_set=key_set,
            model=ai.model,
            effort=ai.effort,
            route=ai.route,
            route_known=route_known,
        ),
        local=LocalProviderStatus(
            configured=bool(ai.ollama_url),
            url_set=bool(ai.ollama_url),
            model=ai.ollama_model,
            embed_model=ai.ollama_embed_model,
        ),
        policies=list(LLM_POLICIES),
        default_policy=DEFAULT_POLICY,
    )


# ---- extraction (AI-001) ----

EXTRACT_ADAPTER = "ai_extract"


class ExtractIn(BaseModel):
    evidence_sha256: str | None = Field(default=None, pattern=r"^[0-9a-f]{64}$")
    note_id: str | None = Field(default=None, max_length=26)

    @model_validator(mode="after")
    def _one_source(self) -> ExtractIn:
        if (self.evidence_sha256 is None) == (self.note_id is None):
            raise ValueError("give evidence_sha256 or note_id, not both")
        return self


class ExtractAccepted(JobAccepted):
    evidence_sha256: str = Field(description="The text the model reads; for a note, its snapshot")


@router.post("/cases/{case_id}/ai/extract", response_model=ExtractAccepted, status_code=202)
async def extract_entities(case_id: str, body: ExtractIn, state: State) -> ExtractAccepted:
    """Extract entities from a text evidence item or a note → job (one `ai_extract` run). A note is
    first saved as text evidence, so every proposal cites the exact text the model read (AI-002).
    The results are proposals (`GET /cases/{case_id}/ai/proposals`)."""
    async with state.db.session() as s, s.begin():
        case = await s.get(Case, case_id)
        if case is None:
            raise Problem(404, "case not found")
        if case.llm_policy not in ("hosted", "local_only"):
            raise Problem(409, "AI is turned off for this case; change its LLM policy first")
        if body.note_id is not None:
            note = await s.get(Note, body.note_id)
            if note is None or note.case_id != case_id:
                raise Problem(404, "note not found")
            if not note.body_md.strip():
                raise Problem(422, "the note is empty")
            ref = await evidence.capture_bytes(
                s,
                state.store,
                case_id=case_id,
                data=note.body_md.encode(),
                provenance=evidence.Provenance(
                    origin="upload", actor="operator", original_name=f"note-{note.id}.md"
                ),
            )
            sha256 = ref.sha256
        else:
            sha256 = str(body.evidence_sha256)
            item = await s.get(EvidenceItem, (sha256, case_id))
            if item is None or item.deleted_at is not None:
                raise Problem(404, "evidence not found in this case")
    try:
        job = await jobs.create_job(
            state.db,
            state.redis,
            state.enqueuer,
            state.registry,
            case_id=case_id,
            adapters=[EXTRACT_ADAPTER],
            input={"evidence_sha256": sha256},
            recipe="entity_extraction",
        )
    except JobRequestError as exc:
        raise Problem(exc.status, exc.detail, errors=exc.errors) from exc
    return ExtractAccepted(job_id=job.id, evidence_sha256=sha256)


# ---- proposals (AI-001, AI-002) ----


class ProposedStatement(BaseModel):
    model_config = ConfigDict(from_attributes=True)
    id: int
    prop: str
    prop_type: str
    value: str
    evidence_sha256: str | None
    confidence: float
    ai_meta: dict[str, Any] | None = Field(
        description="provider, model and prompt version, and the cited passage: quote, start, end "
        "(character offsets in the evidence item's text)"
    )


class ProposalOut(BaseModel):
    id: str = Field(description="<run_id>.<entity_id>")
    run_id: str
    entity_id: str
    entity_schema: str
    caption: str = Field(description="The entity's caption with this proposal accepted")
    entity_live: bool = Field(description="The entity is already in the graph; this adds to it")
    adapter: str | None
    model: str | None
    prompt: str | None
    created_at: datetime
    statements: list[ProposedStatement]
    targets: dict[str, str] = Field(description="Linked entity ID → caption, for entity-typed values")


class ProposalPage(BaseModel):
    items: list[ProposalOut]


class AcceptIn(BaseModel):
    statement_ids: list[int] | None = Field(
        default=None, max_length=500, description="The statements to accept; all when left out"
    )
    edits: dict[int, str] = Field(
        default_factory=dict, description="Statement ID → the operator's value, stated instead"
    )


class RejectOut(BaseModel):
    rejected: int


@router.get("/cases/{case_id}/ai/proposals", response_model=ProposalPage)
async def list_proposals(
    case_id: str, s: DbSession, limit: int = Query(proposals.MAX_PROPOSALS, ge=1, le=proposals.MAX_PROPOSALS)
) -> ProposalPage:
    """Open AI proposals, newest first: one per entity per extraction run, each statement with the
    passage it cites."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    found = await proposals.list_proposals(s, case_id, limit=limit)
    live = await proposals.live_entities(s, {p.entity.id for p in found})
    items: list[ProposalOut] = []
    for p in found:
        meta = p.statements[0].ai_meta or {}
        items.append(
            ProposalOut(
                id=p.id,
                run_id=p.run_id,
                entity_id=p.entity.id,
                entity_schema=p.entity.schema,
                caption=p.preview_caption,
                entity_live=p.entity.id in live,
                adapter=p.adapter,
                model=meta.get("model"),
                prompt=meta.get("prompt"),
                created_at=p.created_at,
                statements=[ProposedStatement.model_validate(st) for st in p.statements],
                targets=p.targets,
            )
        )
    return ProposalPage(items=items)


@router.post("/ai/proposals/{proposal_id}/accept", response_model=EntityDetail, response_model_by_alias=True)
async def accept_proposal(proposal_id: str, body: AcceptIn, s: DbSession) -> EntityDetail:
    """Accept a proposal, or the chosen statements of it with edits; the rest is rejected. An
    edited value becomes the operator's statement, citing the same evidence."""
    try:
        entity = await proposals.accept(s, proposal_id, statement_ids=body.statement_ids, edits=body.edits)
        return await entity_detail(s, entity)
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc


@router.post("/ai/proposals/{proposal_id}/reject", response_model=RejectOut)
async def reject_proposal(proposal_id: str, s: DbSession) -> RejectOut:
    """Turn a proposal down. Its statements stay on record as rejected."""
    try:
        return RejectOut(rejected=await proposals.reject(s, proposal_id))
    except GraphError as exc:
        raise Problem(exc.status, exc.detail) from exc
