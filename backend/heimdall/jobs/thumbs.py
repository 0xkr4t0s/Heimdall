"""Thumbnail runs for reverse-search jobs (M1.9, MV-004, 06 §5).

When an engine run succeeds, its hits' thumbnails that the case doesn't hold yet are fetched by one
`media_thumbs` run added to the same job, so the job (and its SSE stream) ends only once fusion has
every pHash it can get. Thumbnails already in the case, or already asked for by another run of this
job, aren't fetched again.
"""

from __future__ import annotations

from dataclasses import dataclass

from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

from heimdall.adapters.registry import Registry
from heimdall.audit.service import append as audit
from heimdall.core.ids import new_id
from heimdall.evidence.models import EvidenceItem
from heimdall.fusion.fuse import HIT_KIND, THUMBS_ADAPTER
from heimdall.jobs.adapter_state import adapter_state
from heimdall.jobs.models import AdapterRun, Job, RunResult

MAX_URLS = 200  # media_thumbs takes at most this many per run
THUMB_KIND = "Thumbnail"  # media_thumbs' result: the URL as listed and the sha256 of its copy


@dataclass(frozen=True)
class CaseThumb:
    item: EvidenceItem
    run_id: str  # the media_thumbs run whose result named this URL (not `item.run_id`, see below)


async def case_thumbnails(session: AsyncSession, case_id: str, urls: set[str]) -> dict[str, CaseThumb]:
    """The case's live copies of these thumbnail URLs, newest fetch first per URL.

    Looked up through media_thumbs' results, not `EvidenceItem.source_url`: evidence is one row per
    (sha256, case), so a thumbnail whose bytes the case already held (another URL, another adapter)
    keeps the first row's source_url and run. The run returned is the media_thumbs run that fetched
    this URL, which is the provenance of anything stated from the thumbnail."""
    if not urls:
        return {}
    url = RunResult.payload["url"].astext
    rows = (
        await session.execute(
            select(url, EvidenceItem, AdapterRun.id)
            .join(AdapterRun, AdapterRun.id == RunResult.run_id)
            .join(Job, Job.id == AdapterRun.job_id)
            .join(
                EvidenceItem,
                (EvidenceItem.case_id == Job.case_id)
                & (EvidenceItem.sha256 == RunResult.payload["sha256"].astext),
            )
            .where(
                Job.case_id == case_id,
                AdapterRun.adapter == THUMBS_ADAPTER,
                RunResult.kind == THUMB_KIND,
                url.in_(urls),
                EvidenceItem.deleted_at.is_(None),
            )
            .order_by(RunResult.id.desc())
        )
    ).all()
    out: dict[str, CaseThumb] = {}
    for u, item, run_id in rows:
        out.setdefault(u, CaseThumb(item, run_id))
    return out


async def add_thumbs_run(
    session: AsyncSession, registry: Registry, job: Job, run: AdapterRun
) -> AdapterRun | None:
    """Queue a thumbnail run for what `run` found, in the caller's transaction. None when there is
    nothing to fetch, the job is being cancelled, or the adapter is off."""
    if job.cancel_requested or run.adapter == THUMBS_ADAPTER:
        return None
    reg = registry.get(THUMBS_ADAPTER)
    if reg is None:
        return None
    payloads = (
        await session.scalars(
            select(RunResult.payload).where(RunResult.run_id == run.id, RunResult.kind == HIT_KIND)
        )
    ).all()
    wanted = list(dict.fromkeys(u for p in payloads if isinstance(u := p.get("thumb_url"), str) and u))
    if not wanted:
        return None
    have = set(await case_thumbnails(session, job.case_id, set(wanted)))
    asked = (
        await session.scalars(
            select(AdapterRun.input).where(AdapterRun.job_id == job.id, AdapterRun.adapter == THUMBS_ADAPTER)
        )
    ).all()
    for other in asked:
        have.update(other.get("urls", []))
    urls = [u for u in wanted if u not in have][:MAX_URLS]
    if not urls:
        return None
    state = await adapter_state(session, reg)
    if not state.enabled:
        return None
    validated = reg.adapter.Input.model_validate({"urls": urls})
    thumbs = AdapterRun(
        id=new_id(),
        job_id=job.id,
        adapter=THUMBS_ADAPTER,
        adapter_version=reg.adapter.meta.version,
        config_hash=reg.config_hash,
        input=validated.model_dump(mode="json"),
        queue=reg.adapter.meta.queue_name,
        status="queued",
        egress_route=state.egress_route,
    )
    session.add(thumbs)
    await session.flush()
    await audit(
        session,
        actor="system",
        action="job.add_run",
        case_id=job.case_id,
        subject_type="run",
        subject_id=thumbs.id,
        details={"job_id": job.id, "adapter": THUMBS_ADAPTER, "after_run": run.id, "urls": len(urls)},
    )
    return thumbs
