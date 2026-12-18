"""The worker's RunContext implementation (04 §3)."""

from __future__ import annotations

import asyncio
import shutil
import time
from collections.abc import Awaitable, Callable, Mapping
from datetime import UTC, datetime
from pathlib import Path
from typing import Any

import httpx
from pydantic import BaseModel
from redis.asyncio import Redis

from heimdall.adapters.base import (
    BrowserSession,
    CaseFindings,
    Citation,
    GeointSession,
    LlmSession,
    MapTile,
    SkillSession,
)
from heimdall.adapters.registry import RegisteredAdapter, Registry
from heimdall.ai.policy import Providers
from heimdall.core.config import AiSettings
from heimdall.core.db import Database
from heimdall.core.egress import ResolvedRoute, build_http_client
from heimdall.core.errors import ChallengeRequired, NotConfigured, ParseError
from heimdall.core.ids import new_id
from heimdall.core.logging import get_logger
from heimdall.core.ratelimit import RateLimiter
from heimdall.evidence.blobstore import FilesystemBlobStore, link_or_copy_into_temp
from heimdall.evidence.models import EvidenceItem
from heimdall.evidence.service import Provenance, capture_bytes, capture_file, record_archive
from heimdall.evidence.types import EvidenceFile, EvidenceRef
from heimdall.geoint.registry import SkillRegistry
from heimdall.geoint.service import GeointError, read_state
from heimdall.geoint.types import GeointState
from heimdall.graph.service import GraphError, Source, default_confidence, write_entity
from heimdall.jobs import signals
from heimdall.jobs.agent import AgentRuntime
from heimdall.jobs.events import EventEmitter, add_event, publish
from heimdall.jobs.findings import read_case
from heimdall.jobs.geoint import WorkerGeoint
from heimdall.jobs.llm import WorkerLlm
from heimdall.jobs.models import AdapterRun, RunResult
from heimdall.jobs.skills import WorkerSkills
from heimdall.maps.tiles import TileService

# 03 §6: scraped from a page 0.8, AI-extracted 0.7, structured API or tool output 1.0.
_DEFAULT_ORIGIN = {"browser": "capture", "api": "api", "tool": "download", "ai": "api", "collector": "api"}


class WorkerRunContext:
    def __init__(
        self,
        *,
        db: Database,
        redis: Redis,
        store: FilesystemBlobStore,
        reg: RegisteredAdapter,
        run_id: str,
        job_id: str,
        case_id: str,
        route: ResolvedRoute,
        limiter: RateLimiter,
        providers: Callable[[], Awaitable[Providers]] | None = None,
        registry: Registry | None = None,
        tiles: TileService | None = None,
        agent: AgentRuntime | None = None,
        skills: Callable[[], SkillRegistry] | None = None,
        ai_settings: AiSettings | None = None,
    ) -> None:
        self._db = db
        self._tiles = tiles
        self._agent = agent
        self._skills = WorkerSkills(skills)
        self._registry = registry
        self._redis = redis
        self._store = store
        self._reg = reg
        self._route = route
        self._http: httpx.AsyncClient | None = None
        self._browser: BrowserSession | None = None
        self._scratch: Path | None = None
        self._llm: WorkerLlm | None = None
        self._geoint: WorkerGeoint | None = None
        if reg.adapter.meta.kind == "ai" and providers is not None:
            self._llm = WorkerLlm(
                db=db,
                case_id=case_id,
                rate=limiter,
                providers=providers,
                adapter=reg.name,
                job_id=job_id,
                run_id=run_id,
                settings=ai_settings,
            )
        self.run_id = run_id
        self.job_id = job_id
        self.case_id = case_id
        self.rate = limiter
        self.config: dict[str, Any] = dict(reg.config)
        self.cancelled = asyncio.Event()
        self.human_wait_s = 0.0
        self.results = 0
        self.evidence = 0
        self.events = EventEmitter(db, redis, job_id=job_id, run_id=run_id, adapter=reg.name)
        self.log = get_logger(job_id=job_id, run_id=run_id, adapter=reg.name)

    @property
    def http(self) -> httpx.AsyncClient:
        """Built on first use from the run's egress route; every request takes a rate-limit token."""
        if self._http is None:

            async def take_token(_request: httpx.Request) -> None:
                await self.rate.acquire()

            self._http = build_http_client(self._route, event_hooks={"request": [take_token]})
        return self._http

    @property
    def browser(self) -> BrowserSession:
        if self._browser is None:
            raise NotConfigured("only browser adapters get a browser, and only in the browser worker")
        return self._browser

    @property
    def llm(self) -> LlmSession:
        if self._llm is None:
            raise NotConfigured("only ai adapters get the case's LLM")
        return self._llm

    @property
    def geoint(self) -> GeointSession:
        if self._reg.adapter.meta.kind != "ai":
            raise NotConfigured("only ai adapters write to geolocation investigations")
        if self._geoint is None:
            self._geoint = WorkerGeoint(
                db=self._db,
                redis=self._redis,
                adapter=self._reg.name,
                case_id=self.case_id,
                run_id=self.run_id,
                job_id=self.job_id,
                agent=self._agent,
            )
        return self._geoint

    @property
    def skills(self) -> SkillSession:
        if self._reg.adapter.meta.kind != "ai":
            raise NotConfigured("only ai adapters get the geolocation skills")
        return self._skills

    def attach_browser(self, session: BrowserSession) -> None:
        self._browser = session

    @property
    def egress(self) -> ResolvedRoute:
        return self._route

    @property
    def scratch_dir(self) -> Path:
        """Under the store's tmp dir, so captures from it are hard links, not copies."""
        if self._scratch is None:
            self._scratch = self._store.root / "tmp" / f"run-{self.run_id}"
            self._scratch.mkdir(parents=True, exist_ok=True)
        return self._scratch

    async def map_tile(self, source: str | None, z: int, x: int, y: int) -> MapTile | None:
        if self._tiles is None:
            raise NotConfigured("the imagery tile service runs only in the worker")
        name = source or self._tiles.default_source()
        tile = await self._tiles.get(name, z, x, y)
        if tile is None:
            return None
        return MapTile(
            source=name,
            z=z,
            x=x,
            y=y,
            data=tile.data,
            mime=tile.mime,
            encoding=self._tiles.source(name).encoding,
            url=tile.url,
            fetched_at=datetime.fromtimestamp(tile.fetched_at, UTC),
        )

    async def read_evidence(self, sha256: str) -> EvidenceFile | None:
        if len(sha256) != 64:
            return None
        async with self._db.session() as s:
            item = await s.get(EvidenceItem, (sha256.lower(), self.case_id))
        if item is None or item.deleted_at is not None:
            return None
        return EvidenceFile(
            ref=EvidenceRef(
                sha256=item.sha256, case_id=item.case_id, size=item.size, mime=item.mime, phash=item.phash
            ),
            path=self._store.path(item.sha256),
            origin=item.origin,
            source_url=item.source_url,
            original_name=item.original_name,
        )

    async def read_case(
        self,
        *,
        max_entities: int = 150,
        max_statements: int = 40,
        max_notes: int = 40,
        note_chars: int = 2000,
        pivots: bool = False,
    ) -> CaseFindings:
        if self._reg.adapter.meta.kind != "ai":
            raise NotConfigured("only ai adapters read a whole case")
        if pivots and self._registry is None:
            raise NotConfigured("this run has no adapter registry to find pivots in")
        async with self._db.session() as s:
            return await read_case(
                s,
                self._registry or Registry([], environ={}),
                self.case_id,
                max_entities=max_entities,
                max_statements=max_statements,
                max_notes=max_notes,
                note_chars=note_chars,
                pivots=pivots,
            )

    async def read_geoint(self, investigation_id: str, *, max_steps: int = 200) -> GeointState:
        if self._reg.adapter.meta.kind != "ai":
            raise NotConfigured("only ai adapters read geolocation investigations")
        async with self._db.session() as s:
            try:
                return await read_state(s, investigation_id, case_id=self.case_id, max_steps=max_steps)
            except GeointError as exc:
                raise ParseError(f"read_geoint({investigation_id}): {exc.detail}") from exc

    async def progress(self, pct: float, msg: str) -> None:
        await self.events.emit("progress", {"pct": round(max(0.0, min(100.0, pct)), 1), "msg": msg})

    async def result(self, r: BaseModel) -> None:
        payload = r.model_dump(mode="json")
        async with self._db.session() as s, s.begin():
            s.add(RunResult(id=new_id(), run_id=self.run_id, kind=type(r).__name__, payload=payload))
            event = await add_event(
                s, job_id=self.job_id, run_id=self.run_id, type_="result", payload=payload
            )
        await publish(self._redis, event, self._reg.name)
        self.results += 1

    async def capture(
        self,
        data: bytes | Path,
        *,
        mime: str | None = None,
        source_url: str | None = None,
        derived_from: str | None = None,
        transform: dict[str, Any] | None = None,
        origin: str | None = None,
        original_name: str | None = None,
    ) -> EvidenceRef:
        meta = self._reg.adapter.meta
        provenance = Provenance(
            origin=origin or ("derived" if derived_from else _DEFAULT_ORIGIN[meta.kind]),
            actor=f"adapter:{meta.name}",
            source_url=source_url,
            original_name=original_name,
            adapter=meta.name,
            adapter_version=meta.version,
            run_id=self.run_id,
            derived_from_sha256=derived_from,
            transform=transform,
        )
        # `mime` is a hint from the adapter; the stored type is always sniffed from the bytes (05 §2.3).
        async with self._db.session() as s, s.begin():
            if isinstance(data, Path):
                tmp = await asyncio.to_thread(link_or_copy_into_temp, self._store, data)
                ref = await capture_file(
                    s, self._store, case_id=self.case_id, path=tmp, provenance=provenance
                )
            else:
                ref = await capture_bytes(
                    s, self._store, case_id=self.case_id, data=data, provenance=provenance
                )
            event = await add_event(
                s,
                job_id=self.job_id,
                run_id=self.run_id,
                type_="evidence",
                payload=ref.model_dump(mode="json"),
            )
        await publish(self._redis, event, self._reg.name)
        self.evidence += 1
        return ref

    async def record_archive(self, sha256: str, service: str, entry: dict[str, Any]) -> None:
        async with self._db.session() as s, s.begin():
            await record_archive(
                s,
                sha256=sha256,
                case_id=self.case_id,
                service=service,
                entry=entry,
                actor=f"adapter:{self._reg.name}",
                run_id=self.run_id,
            )

    async def emit_entity(
        self,
        schema: str,
        props: dict[str, Any],
        *,
        evidence: EvidenceRef | None = None,
        confidence: float | None = None,
        ai: Mapping[str, str] | None = None,
        citations: Mapping[str, Mapping[str, Citation]] | None = None,
        on_invalid: Callable[[str], None] | None = None,
    ) -> str:
        """Write the entity's statements with this run as provenance (03 §5) and stream an `entity`
        event. Returns the entity ID, to reference from later emits (e.g. `Ownership.owner`)."""
        meta = self._reg.adapter.meta
        if evidence is not None and evidence.case_id != self.case_id:
            raise ParseError(f"evidence {evidence.sha256} belongs to another case")
        is_ai = meta.kind == "ai"
        if is_ai and not ai:
            raise ParseError("ai adapters state the model and prompt of their output (AI-002): pass ai=")
        source = Source(
            origin="ai" if is_ai else "adapter",
            actor=f"adapter:{meta.name}",
            adapter=meta.name,
            run_id=self.run_id,
            evidence_sha256=evidence.sha256 if evidence is not None else None,
            confidence=default_confidence(meta.kind) if confidence is None else confidence,
            ai_status="proposed" if is_ai else None,  # AI-001: the operator accepts or rejects
            ai_meta=dict(ai) if is_ai and ai else None,
        )
        cited = (
            {p: {v: c.model_dump() for v, c in by_value.items()} for p, by_value in citations.items()}
            if citations
            else None
        )
        async with self._db.session() as s, s.begin():
            try:
                written = await write_entity(
                    s,
                    case_id=self.case_id,
                    schema=schema,
                    props=props,
                    source=source,
                    citations=cited,
                    on_invalid=on_invalid,
                )
            except GraphError as exc:
                raise ParseError(f"emit_entity({schema}): {exc.detail}") from exc
            event = await add_event(
                s,
                job_id=self.job_id,
                run_id=self.run_id,
                type_="entity",
                payload={
                    "id": written.entity.id,
                    "schema": written.entity.schema,
                    "caption": written.entity.caption,
                    "created": written.created,
                    "statements": written.new_statements,
                },
            )
        await publish(self._redis, event, self._reg.name)
        return written.entity.id

    async def needs_human(self, reason: str, timeout_s: int = 600) -> None:
        """Pause until the operator resumes (UI-003). Waiting does not count towards the run timeout."""
        await self._set_status("needs_human", {"reason": reason, "timeout_s": timeout_s})
        await self.events.emit("needs_human", {"reason": reason, "timeout_s": timeout_s})
        started = time.monotonic()
        try:
            while True:
                if await signals.take_resume(self._redis, self.run_id):
                    break
                if self.cancelled.is_set():
                    return
                if time.monotonic() - started > timeout_s:
                    raise ChallengeRequired(f"not solved within {timeout_s}s: {reason}")
                await asyncio.sleep(0.5)
        finally:
            self.human_wait_s += time.monotonic() - started
        await self._set_status("running", {})

    async def _set_status(self, status: str, payload: dict[str, Any]) -> None:
        async with self._db.session() as s, s.begin():
            run = await s.get(AdapterRun, self.run_id)
            assert run is not None
            run.status = status
            event = await add_event(
                s,
                job_id=self.job_id,
                run_id=self.run_id,
                type_="run_status",
                payload={"status": status, **payload},
            )
        await publish(self._redis, event, self._reg.name)

    async def aclose(self) -> None:
        if self._llm is not None:
            await self._llm.aclose()
        if self._http is not None:
            await self._http.aclose()
        if self._scratch is not None:
            await asyncio.to_thread(shutil.rmtree, self._scratch, ignore_errors=True)
