"""AI: provider status for Settings and its write-only Anthropic key (AI-006; never a key's value,
NFR-008, ADR-0028), entity extraction and
the proposals queue (AI-001, AI-002), case summaries and next-step suggestions (AI-003, AI-004)."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal

from fastapi import APIRouter, Query, Response
from pydantic import BaseModel, ConfigDict, Field, SecretStr, model_validator
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.ai_suggest.adapter import PivotSuggestions, Suggestion
from heimdall.adapters.ai_summary.adapter import CaseSummary
from heimdall.adapters.case_kit import CaseInput
from heimdall.ai.policy import DEFAULT_POLICY, LLM_POLICIES
from heimdall.api.deps import DbSession, RequireOperator, State
from heimdall.api.problems import Problem
from heimdall.api.routes.graph import EntityDetail, entity_detail
from heimdall.api.routes.jobs import JobAccepted
from heimdall.api.state import AppState
from heimdall.audit.service import append as audit
from heimdall.cases.models import Case, Note
from heimdall.core import vault
from heimdall.evidence import service as evidence
from heimdall.evidence.models import EvidenceItem
from heimdall.graph import proposals
from heimdall.graph.service import GraphError
from heimdall.jobs import service as jobs
from heimdall.jobs.adapter_state import adapter_state
from heimdall.jobs.findings import covers
from heimdall.jobs.models import AdapterRun, Job, RunResult
from heimdall.jobs.service import JobRequestError

router = APIRouter(tags=["ai"], dependencies=[RequireOperator])


class HostedProviderStatus(BaseModel):
    configured: bool
    api_key_set: bool
    api_key_source: Literal["settings", "environment"] | None = Field(
        description="Where the key in use comes from: entered in Settings (wins) or the environment"
    )
    api_key_hint: str | None = Field(description="The last 4 characters of a key entered in Settings")
    api_key_updated_at: datetime | None
    api_key_problem: str | None = Field(
        description="Why the key entered in Settings can't be used (HEIMDALL_SECRETS_KEY missing or changed)"
    )
    key_storage_ready: bool = Field(description="HEIMDALL_SECRETS_KEY is set, so a key can be entered here")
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
async def get_ai_status(state: State, s: DbSession) -> AiStatus:
    """Which LLM providers are configured (ADR-0010). Nothing is contacted, and no key's value is
    returned: for a key entered in Settings, only its last 4 characters."""
    ai = state.settings.ai
    stored = await vault.info(s, state.settings.secrets_key, vault.ANTHROPIC_API_KEY)
    env_set = bool(ai.anthropic_api_key and ai.anthropic_api_key.get_secret_value())
    problem: str | None = None
    if stored is not None and not stored.readable:
        problem = (
            "the key entered here can't be decrypted: HEIMDALL_SECRETS_KEY is missing or changed, or the "
            "stored value is damaged; enter it again"
        )
    source: Literal["settings", "environment"] | None = (
        "settings" if stored is not None else "environment" if env_set else None
    )
    key_set = stored.readable if stored is not None else env_set  # a stored key never falls back
    route_known = ai.route in state.settings.egress_routes
    return AiStatus(
        hosted=HostedProviderStatus(
            configured=key_set and route_known,
            api_key_set=key_set,
            api_key_source=source,
            api_key_hint=(stored.hint or None) if stored else None,
            api_key_updated_at=stored.updated_at if stored else None,
            api_key_problem=problem,
            key_storage_ready=_storage_ready(state),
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


def _storage_ready(state: AppState) -> bool:
    try:
        vault.Vault(state.settings.secrets_key)
    except vault.VaultError:
        return False
    return True


class AnthropicKeyIn(BaseModel):
    api_key: SecretStr = Field(description="Write-only: never returned or logged")

    @model_validator(mode="after")
    def _clean(self) -> AnthropicKeyIn:
        key = self.api_key.get_secret_value().strip()
        if not 20 <= len(key) <= 500 or any(c.isspace() for c in key):
            raise ValueError("that doesn't look like an API key")
        self.api_key = SecretStr(key)
        return self


@router.put("/ai/anthropic-key", response_model=AiStatus)
async def set_anthropic_key(body: AnthropicKeyIn, state: State, s: DbSession) -> AiStatus:
    """Enter or replace the Anthropic API key (ADR-0028). It is stored encrypted under
    HEIMDALL_SECRETS_KEY and takes over from HEIMDALL_AI__ANTHROPIC_API_KEY for the next AI run. It
    is never returned; the status shows its last 4 characters. 409 when HEIMDALL_SECRETS_KEY isn't set."""
    try:
        box = vault.Vault(state.settings.secrets_key)
    except vault.VaultError as exc:
        raise Problem(409, str(exc)) from exc
    await vault.put(s, box, vault.ANTHROPIC_API_KEY, body.api_key.get_secret_value())
    await audit(
        s,
        actor="operator",
        action="settings.secret_set",
        subject_type="secret",
        subject_id=vault.ANTHROPIC_API_KEY,
    )
    return await get_ai_status(state, s)


@router.delete("/ai/anthropic-key", status_code=204)
async def clear_anthropic_key(s: DbSession) -> Response:
    """Remove the key entered in Settings. HEIMDALL_AI__ANTHROPIC_API_KEY, if set, is used again."""
    if await vault.clear(s, vault.ANTHROPIC_API_KEY):
        await audit(
            s,
            actor="operator",
            action="settings.secret_clear",
            subject_type="secret",
            subject_id=vault.ANTHROPIC_API_KEY,
        )
    return Response(status_code=204)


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


# ---- case summary and next-step suggestions (AI-003, AI-004) ----

SUMMARY_ADAPTER = "ai_summary"
SUGGEST_ADAPTER = "ai_suggest"


async def _start_case_job(
    state: AppState, case_id: str, adapter: str, recipe: str, body: CaseInput
) -> JobAccepted:
    async with state.db.session() as s:
        case = await s.get(Case, case_id)
        if case is None:
            raise Problem(404, "case not found")
        if case.llm_policy not in ("hosted", "local_only"):
            raise Problem(409, "AI is turned off for this case; change its LLM policy first")
    try:
        job = await jobs.create_job(
            state.db,
            state.redis,
            state.enqueuer,
            state.registry,
            case_id=case_id,
            adapters=[adapter],
            input=body.model_dump(),
            recipe=recipe,
        )
    except JobRequestError as exc:
        raise Problem(exc.status, exc.detail, errors=exc.errors) from exc
    return JobAccepted(job_id=job.id)


class Generated(BaseModel):
    job_id: str
    run_id: str
    created_at: datetime


async def _latest(s: AsyncSession, case_id: str, adapter: str, kind: str) -> tuple[RunResult, str] | None:
    row = (
        await s.execute(
            select(RunResult, AdapterRun.job_id)
            .join(AdapterRun, AdapterRun.id == RunResult.run_id)
            .join(Job, Job.id == AdapterRun.job_id)
            .where(Job.case_id == case_id, AdapterRun.adapter == adapter, RunResult.kind == kind)
            .order_by(RunResult.created_at.desc(), RunResult.id.desc())
            .limit(1)
        )
    ).first()
    return (row[0], row[1]) if row else None


async def _pending(s: AsyncSession, case_id: str, adapter: str) -> str | None:
    return await s.scalar(
        select(Job.id)
        .join(AdapterRun, AdapterRun.job_id == Job.id)
        .where(
            Job.case_id == case_id,
            AdapterRun.adapter == adapter,
            AdapterRun.status.in_(("queued", "running")),
        )
        .order_by(Job.created_at.desc())
        .limit(1)
    )


class GeneratedSummary(Generated, CaseSummary):
    pass


class LatestSummary(BaseModel):
    latest: GeneratedSummary | None = Field(description="The newest summary of the case, if any")
    pending_job_id: str | None = Field(description="A summary job still queued or running")


@router.post("/cases/{case_id}/ai/summary", response_model=JobAccepted, status_code=202)
async def summarise_case(case_id: str, state: State, body: CaseInput | None = None) -> JobAccepted:
    """Summarise the case's current findings → job (one `ai_summary` run, recipe `case_summary`).
    Every point cites the statements and notes behind it (AI-002). 409 when the case's
    `llm_policy` is `disabled`."""
    return await _start_case_job(state, case_id, SUMMARY_ADAPTER, "case_summary", body or CaseInput())


@router.get("/cases/{case_id}/ai/summary", response_model=LatestSummary)
async def latest_summary(case_id: str, s: DbSession) -> LatestSummary:
    """The newest case summary, and a summary job still running, if any."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    found = await _latest(s, case_id, SUMMARY_ADAPTER, "CaseSummary")
    latest = (
        GeneratedSummary.model_validate(
            {
                **found[0].payload,
                "job_id": found[1],
                "run_id": found[0].run_id,
                "created_at": found[0].created_at,
            }
        )
        if found
        else None
    )
    return LatestSummary(latest=latest, pending_job_id=await _pending(s, case_id, SUMMARY_ADAPTER))


class NextStepOut(Suggestion):
    enabled: bool = Field(description="The adapter is on now")
    off_reason: str | None
    started_job_id: str | None = Field(description="A job started with this input since the suggestion")
    started_status: str | None


class GeneratedSuggestions(Generated, PivotSuggestions):
    suggestions: list[NextStepOut]  # pyright: ignore[reportIncompatibleVariableOverride]


class LatestSuggestions(BaseModel):
    latest: GeneratedSuggestions | None = Field(description="The newest suggestions for the case, if any")
    pending_job_id: str | None = Field(description="A suggestions job still queued or running")


@router.post("/cases/{case_id}/ai/suggestions", response_model=JobAccepted, status_code=202)
async def suggest_next_steps(case_id: str, state: State, body: CaseInput | None = None) -> JobAccepted:
    """Suggest the next adapter runs → job (one `ai_suggest` run, recipe `pivot_suggestions`). The
    model chooses among the case's pivots that haven't run yet. 409 when the case's `llm_policy` is
    `disabled`."""
    return await _start_case_job(state, case_id, SUGGEST_ADAPTER, "pivot_suggestions", body or CaseInput())


@router.get("/cases/{case_id}/ai/suggestions", response_model=LatestSuggestions)
async def latest_suggestions(case_id: str, s: DbSession, state: State) -> LatestSuggestions:
    """The newest suggestions, each with whether its adapter is on now and the job started from it
    since, if any; and a suggestions job still running."""
    if await s.get(Case, case_id) is None:
        raise Problem(404, "case not found")
    pending = await _pending(s, case_id, SUGGEST_ADAPTER)
    found = await _latest(s, case_id, SUGGEST_ADAPTER, "PivotSuggestions")
    if found is None:
        return LatestSuggestions(latest=None, pending_job_id=pending)
    result, job_id = found
    made = PivotSuggestions.model_validate(result.payload)
    runs = (
        await s.execute(
            select(AdapterRun.adapter, AdapterRun.input, AdapterRun.status, Job.id)
            .join(Job, Job.id == AdapterRun.job_id)
            .where(
                Job.case_id == case_id,
                Job.created_at >= result.created_at,
                AdapterRun.adapter.in_({x.adapter for x in made.suggestions}),
            )
            .order_by(Job.created_at.desc())
        )
    ).all()
    out: list[NextStepOut] = []
    for sug in made.suggestions:
        reg = state.registry.get(sug.adapter)
        adapter_on = await adapter_state(s, reg) if reg is not None else None
        started = next((r for r in runs if r.adapter == sug.adapter and covers(r.input, sug.input)), None)
        out.append(
            NextStepOut(
                **sug.model_dump(),
                enabled=bool(adapter_on and adapter_on.enabled),
                off_reason=(adapter_on.reason if adapter_on else "no such adapter any more"),
                started_job_id=started.id if started else None,
                started_status=started.status if started else None,
            )
        )
    latest = GeneratedSuggestions.model_validate(
        {
            **made.model_dump(),
            "suggestions": out,
            "job_id": job_id,
            "run_id": result.run_id,
            "created_at": result.created_at,
        }
    )
    return LatestSuggestions(latest=latest, pending_job_id=pending)
