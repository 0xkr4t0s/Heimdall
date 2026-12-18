"""A fake RunContext for adapter contract tests (04 §8, 08 §2). No database, Redis or network.

ctx = FakeContext(ADAPTER, scratch=tmp_path)
summary = await ADAPTER.run(ctx, ADAPTER.Input(...))
assert ctx.results and ctx.captures and ctx.entities
"""

from __future__ import annotations

import asyncio
import contextlib
import functools
import hashlib
import http.server
import threading
from collections.abc import AsyncIterator, Awaitable, Callable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import httpx
import magic
from playwright.async_api import Page, Route, async_playwright
from pydantic import BaseModel

from heimdall.adapters.base import (
    Adapter,
    BrowserSession,
    CaseFindings,
    Citation,
    GeointSession,
    LlmImage,
    LlmReply,
    LlmSession,
    MapTile,
    SkillChoice,
    SkillInfo,
    SkillSession,
)
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import NotConfigured, ParseError
from heimdall.core.imaging import phash_or_none
from heimdall.evidence.types import EvidenceFile, EvidenceRef
from heimdall.geoint.types import (
    CandidateIn,
    CandidateScore,
    ClueIn,
    GeointState,
    StepKind,
    ToolBox,
    ToolRequest,
    Usage,
)
from heimdall.graph.identity import entity_id as graph_entity_id
from heimdall.graph.normalize import NormalizationError
from heimdall.graph.props import clean_props


class _Log:
    def __init__(self) -> None:
        self.lines: list[tuple[str, str, dict[str, Any]]] = []

    def info(self, event: str, **kw: Any) -> None:
        self.lines.append(("info", event, kw))

    def warning(self, event: str, **kw: Any) -> None:
        self.lines.append(("warning", event, kw))

    def error(self, event: str, **kw: Any) -> None:
        self.lines.append(("error", event, kw))


class _Rate:
    def __init__(self) -> None:
        self.tokens = 0

    async def acquire(self) -> None:
        self.tokens += 1


@dataclass
class EmittedEntity:
    """An entity as the fake context's graph holds it: cleaned values per property."""

    id: str
    schema: str
    props: dict[str, list[str]] = field(default_factory=dict)


@dataclass
class FakeLlm:
    """`ctx.llm` for `ai` adapter tests: replies are scripted JSON strings, validated against the
    schema the adapter asks for, as the real providers do. Records every call."""

    replies: list[str] = field(default_factory=list[str])
    model: str = "fake-model"
    provider: str = "anthropic"
    is_hosted: bool = True
    max_input_chars: int | None = None
    has_vision: bool = True
    calls: list[dict[str, Any]] = field(default_factory=list[dict[str, Any]])

    async def hosted(self) -> bool:
        return self.is_hosted

    async def input_chars(self) -> int | None:
        return self.max_input_chars

    async def vision(self) -> bool:
        return self.has_vision

    async def structured[T: BaseModel](
        self,
        prompt: str,
        schema: type[T],
        images: Sequence[LlmImage] = (),
        /,
        *,
        version: int | None = None,
        **values: str,
    ) -> LlmReply[T]:
        if images and not self.has_vision:
            raise NotConfigured("the fake model can't take images")
        call: dict[str, Any] = {"prompt": prompt, "version": version, "schema": schema, **values}
        if images:
            call["images"] = list(images)
        self.calls.append(call)
        data = schema.model_validate_json(self.replies.pop(0))
        provenance = {"provider": self.provider, "model": self.model, "prompt": f"{prompt}.v{version or 1}"}
        return LlmReply(data=data, provenance=provenance)


class FakeGeoint:
    """Records what an adapter writes to geolocation investigations, in order, as
    `(method, investigation_id, args)`. IDs handed back are `clue-1`, `cand-1`, ...
    `toolbox` is what `tools()` answers (default: round 1, autopilot, no tools, plenty of budget)."""

    def __init__(self, toolbox: ToolBox | None = None) -> None:
        self.calls: list[tuple[str, str, dict[str, Any]]] = []
        self._n = 0
        self.toolbox = toolbox or ToolBox(
            round=1,
            mode="autopilot",
            tools=[],
            outside_tools="ask",
            rounds_left=8,
            tool_calls_left=30,
            input_tokens_left=400_000,
        )

    async def tools(self, investigation_id: str) -> ToolBox:
        return self.toolbox

    async def finish_round(
        self, investigation_id: str, *, tool_calls: Sequence[ToolRequest] = (), done: str | None = None
    ) -> None:
        if done is not None and tool_calls:
            raise ParseError("geoint finish_round: a round that is done asks for no more tools")
        self.calls.append(("finish_round", investigation_id, {"tool_calls": list(tool_calls), "done": done}))

    def _ids(self, prefix: str, n: int) -> list[str]:
        out = [f"{prefix}-{self._n + i + 1}" for i in range(n)]
        self._n += n
        return out

    async def add_clues(
        self, investigation_id: str, clues: Sequence[ClueIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        if not ai:
            raise ParseError("ai adapters state the model and prompt of their output (AI-002): pass ai=")
        self.calls.append(("add_clues", investigation_id, {"clues": list(clues), "ai": dict(ai)}))
        return self._ids("clue", len(clues))

    async def add_candidates(
        self, investigation_id: str, candidates: Sequence[CandidateIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        if not ai:
            raise ParseError("ai adapters state the model and prompt of their output (AI-002): pass ai=")
        self.calls.append(
            ("add_candidates", investigation_id, {"candidates": list(candidates), "ai": dict(ai)})
        )
        return self._ids("cand", len(candidates))

    async def score_candidates(self, investigation_id: str, scores: Sequence[CandidateScore]) -> None:
        self.calls.append(("score_candidates", investigation_id, {"scores": list(scores)}))

    async def add_step(self, investigation_id: str, kind: StepKind, payload: dict[str, Any]) -> int:
        if kind == "operator":
            raise ParseError("geoint step: only the operator writes operator steps")
        self.calls.append(("add_step", investigation_id, {"kind": kind, "payload": payload}))
        return sum(1 for c in self.calls if c[0] == "add_step")

    async def update(
        self,
        investigation_id: str,
        *,
        status: str | None = None,
        skills: Sequence[str] | None = None,
        used: Usage | None = None,
    ) -> None:
        self.calls.append(("update", investigation_id, {"status": status, "skills": skills, "used": used}))


@dataclass
class FakeSkill:
    """A skill for `FakeSkills`: its catalogue entry, its instructions and its reference files."""

    info: SkillInfo
    body: str = ""
    references: dict[str, str] = field(default_factory=dict[str, str])


class FakeSkills:
    """`ctx.skills` for `ai` adapter tests: an in-memory pack that selects the way the registry does
    (requested first, then always-offered and scene matches, regions dropping out)."""

    def __init__(self, skills: Sequence[FakeSkill] = ()) -> None:
        self._skills = {s.info.id: s for s in skills}

    def _get(self, skill_id: str) -> FakeSkill:
        if skill_id not in self._skills:
            raise ParseError(f"skills: no skill named {skill_id!r}")
        return self._skills[skill_id]

    async def catalogue(self) -> list[SkillInfo]:
        return [self._skills[k].info for k in sorted(self._skills)]

    async def catalogue_text(self) -> str:
        return "\n".join(f"- {s.ref}: {s.description}" for s in await self.catalogue())

    async def select(
        self,
        scene_tags: Sequence[str],
        *,
        requested: Sequence[str] = (),
        countries: Sequence[str] | None = None,
    ) -> list[SkillChoice]:
        tags = set(scene_tags)
        wanted = [r for r in dict.fromkeys(requested) if r in self._skills]
        allowed = None if countries is None else {c.upper() for c in countries}
        ordered = [self._skills[r].info for r in wanted]
        ordered += [s for s in await self.catalogue() if s.id not in wanted]
        out: list[SkillChoice] = []
        for info in ordered:
            if allowed is not None and "*" not in info.regions and not allowed & set(info.regions):
                continue
            always = not info.scene_tags or "any" in info.scene_tags
            if info.id in wanted:
                reason = "requested"
            elif always:
                reason = "always"
            elif tags & set(info.scene_tags):
                reason = "scene"
            else:
                continue
            down = "streetview_meta" in info.scene_tags and "streetview_meta" not in tags
            out.append(SkillChoice(skill=info, reason=reason, downweighted=down))  # type: ignore[arg-type]
        return out

    async def render(self, skill_id: str) -> str:
        skill = self._get(skill_id)
        return f"## Skill {skill.info.ref}\n\n{skill.body.strip()}\n"

    async def reference(self, skill_id: str, name: str) -> str:
        skill = self._get(skill_id)
        wanted = name if name.startswith("references/") else f"references/{name}"
        if wanted not in skill.references:
            raise ParseError(f"skills: {skill_id} has no reference {name!r}")
        return skill.references[wanted]


class FakeContext:
    """Records everything an adapter sends through the context.

    `http` is only available when a client is passed (e.g. one wired to respx); otherwise any
    network use fails the test. Captured files are hashed and kept in memory, keyed by SHA-256,
    so tests can assert on exact bytes; their type is sniffed from the bytes, as in the real
    store. `evidence_items` stands in for the case's evidence.
    """

    def __init__(
        self,
        adapter: Adapter,
        *,
        scratch: Path | None = None,
        config: dict[str, Any] | None = None,
        http: httpx.AsyncClient | None = None,
        route: ResolvedRoute | None = None,
        browser: BrowserSession | None = None,
        on_handoff: Callable[[str], Awaitable[None]] | None = None,
        llm: FakeLlm | None = None,
        findings: CaseFindings | None = None,
        tiles: Callable[[str | None, int, int, int], MapTile | None] | None = None,
        geoint_state: GeointState | None = None,
        toolbox: ToolBox | None = None,
        skills: FakeSkills | None = None,
    ) -> None:
        self.run_id, self.case_id, self.job_id = "run", "case", "job"
        self.config: dict[str, Any] = dict(adapter.meta.config) if config is None else config
        self.cancelled = asyncio.Event()
        self.log = _Log()
        self.rate = _Rate()
        self.results: list[BaseModel] = []
        self.captures: list[dict[str, Any]] = []
        self.blobs: dict[str, bytes] = {}
        self.progress_calls: list[tuple[float, str]] = []
        self.handoffs: list[str] = []
        self.evidence_items: dict[str, EvidenceFile] = {}
        self.archives: dict[str, dict[str, dict[str, Any]]] = {}  # sha256 → service → entry
        self.entities: dict[str, EmittedEntity] = {}  # entity ID → merged statements
        self.emits: list[dict[str, Any]] = []  # every emit_entity call, in order
        self._scratch = scratch
        self._http = http
        self._route = route or ResolvedRoute(label="direct", proxy=None)
        self._browser = browser
        self._on_handoff = on_handoff
        self._llm = llm
        self.findings = findings
        self.case_reads: list[dict[str, Any]] = []
        self._tiles = tiles
        self.tile_requests: list[tuple[str | None, int, int, int]] = []
        self.geoint_state = geoint_state
        self.fake_geoint = FakeGeoint(toolbox)
        self.fake_skills = skills or FakeSkills()

    @property
    def tokens(self) -> int:
        return self.rate.tokens

    @property
    def http(self) -> httpx.AsyncClient:
        if self._http is None:
            raise AssertionError("this test does not allow network use")
        return self._http

    @property
    def browser(self) -> BrowserSession:
        if self._browser is None:
            raise AssertionError("pass browser= (e.g. heimdall.adapters.testing.fixture_browser) to use it")
        return self._browser

    @property
    def llm(self) -> LlmSession:
        if self._llm is None:
            raise AssertionError("pass llm=FakeLlm(replies=[...]) to use the LLM")
        return self._llm

    @property
    def geoint(self) -> GeointSession:
        return self.fake_geoint

    @property
    def skills(self) -> SkillSession:
        """`skills=FakeSkills([...])`; an empty pack when none is passed."""
        return self.fake_skills

    async def read_geoint(self, investigation_id: str, *, max_steps: int = 200) -> GeointState:
        """`geoint_state` as given, when its investigation is the one asked for."""
        if self.geoint_state is None:
            raise AssertionError("pass geoint_state=GeointState(...) to read an investigation")
        if self.geoint_state.investigation.id != investigation_id:
            raise ParseError(f"read_geoint({investigation_id}): investigation not found")
        return self.geoint_state

    @property
    def egress(self) -> ResolvedRoute:
        return self._route

    @property
    def scratch_dir(self) -> Path:
        if self._scratch is None:
            raise AssertionError("pass scratch=tmp_path to use the scratch directory")
        self._scratch.mkdir(parents=True, exist_ok=True)
        return self._scratch

    async def progress(self, pct: float, msg: str) -> None:
        self.progress_calls.append((pct, msg))

    async def result(self, r: BaseModel) -> None:
        self.results.append(r)

    async def capture(self, data: bytes | Path, **kw: Any) -> EvidenceRef:
        raw = await asyncio.to_thread(data.read_bytes) if isinstance(data, Path) else data
        sha256 = hashlib.sha256(raw).hexdigest()
        self.blobs[sha256] = raw
        self.captures.append({"data": data, "sha256": sha256, **kw})
        mime = _sniff(raw)
        return EvidenceRef(
            sha256=sha256,
            case_id=self.case_id,
            size=len(raw),
            mime=mime,
            phash=phash_or_none(raw) if mime.startswith("image/") else None,  # as the real store does
        )

    async def map_tile(self, source: str | None, z: int, x: int, y: int) -> MapTile | None:
        """From `tiles` (a function of source, z, x, y), recording each request."""
        if self._tiles is None:
            raise AssertionError("pass tiles=... to use the tile service")
        self.tile_requests.append((source, z, x, y))
        return self._tiles(source, z, x, y)

    async def read_evidence(self, sha256: str) -> EvidenceFile | None:
        return self.evidence_items.get(sha256)

    async def read_case(
        self,
        *,
        max_entities: int = 150,
        max_statements: int = 40,
        max_notes: int = 40,
        note_chars: int = 2000,
        pivots: bool = False,
    ) -> CaseFindings:
        """`findings` as given (pivots only when asked for); the limits are recorded, not applied."""
        if self.findings is None:
            raise AssertionError("pass findings=CaseFindings(...) to read the case")
        self.case_reads.append(
            {
                "max_entities": max_entities,
                "max_statements": max_statements,
                "max_notes": max_notes,
                "note_chars": note_chars,
                "pivots": pivots,
            }
        )
        return self.findings if pivots else self.findings.model_copy(update={"pivots": []})

    async def record_archive(self, sha256: str, service: str, entry: dict[str, Any]) -> None:
        if sha256 not in self.blobs and sha256 not in self.evidence_items:
            raise AssertionError(f"record_archive on {sha256}, which is not evidence of this run")
        self.archives.setdefault(sha256, {})[service] = entry

    def add_evidence(self, path: Path, *, mime: str, origin: str = "upload", **kw: Any) -> EvidenceFile:
        """Make an existing file look like evidence of this case."""
        raw = path.read_bytes()
        item = EvidenceFile(
            ref=EvidenceRef(
                sha256=hashlib.sha256(raw).hexdigest(), case_id=self.case_id, size=len(raw), mime=mime
            ),
            path=path,
            origin=origin,
            **kw,
        )
        self.evidence_items[item.ref.sha256] = item
        return item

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
        """Cleans the props as the real store does, so a bad value fails the adapter's own test,
        and returns the same entity ID. Entity references must name an entity emitted earlier."""
        values = clean_props(schema, props, on_invalid=on_invalid)
        if on_invalid is not None:
            props = {}
            for v in values:
                props.setdefault(v.prop, []).append(v.value)
            if not values:
                raise ParseError(f"emit_entity({schema}): no property values to state")
        for value in values:
            if value.prop_type == "entity" and value.value not in self.entities:
                raise AssertionError(f"{schema}.{value.prop} names {value.value}, which was not emitted")
        if (
            evidence is not None
            and evidence.sha256 not in self.blobs
            and evidence.sha256 not in self.evidence_items
        ):
            raise AssertionError(f"emit_entity cites {evidence.sha256}, which is not evidence of this run")
        try:
            entity_id = graph_entity_id(self.case_id, schema, props)
        except NormalizationError as exc:
            if on_invalid is None:
                raise
            raise ParseError(f"emit_entity({schema}): {exc}") from exc  # as the real store reports it
        entity = self.entities.setdefault(entity_id, EmittedEntity(entity_id, schema))
        for value in values:
            if value.value not in entity.props.setdefault(value.prop, []):
                entity.props[value.prop].append(value.value)
        self.emits.append(
            {
                "id": entity_id,
                "schema": schema,
                "props": props,
                "evidence": evidence,
                "confidence": confidence,
                "ai": ai,
                "citations": citations,
            }
        )
        return entity_id

    async def needs_human(self, reason: str, timeout_s: int = 600) -> None:
        """Records the hand-off; `on_handoff` stands in for the operator (e.g. it fixes the page)."""
        self.handoffs.append(reason)
        if self._on_handoff is not None:
            await self._on_handoff(reason)


def _sniff(raw: bytes) -> str:
    return str(magic.from_buffer(raw[:65536], mime=True))  # pyright: ignore[reportUnknownMemberType]


@dataclass
class _FixtureBrowser:
    page: Page
    profile: str = "fixture/0"
    browser_version: str | None = None


_LOCAL = ("http://127.0.0.1", "http://localhost", "data:", "about:", "blob:")


async def _offline(route: Route) -> None:
    if route.request.url.startswith(_LOCAL):
        await route.continue_()
    else:
        await route.abort("internetdisconnected")


@contextlib.asynccontextmanager
async def fixture_browser(*, offline: bool = True) -> AsyncIterator[_FixtureBrowser]:
    """A headless Chromium page for browser adapter contract tests (04 §8): pass it as
    `FakeContext(..., browser=b)` and point it at `serve_fixtures(...)`, or answer an engine's URLs
    with saved pages through `b.page.route(...)`. Offline (the default), every other request is
    aborted, so a saved page can't reach the real site (08 §2.4). Production runs get their browser
    from the runner; adapters never launch one."""
    async with async_playwright() as pw:
        browser = await pw.chromium.launch(headless=True)
        try:
            context = await browser.new_context()
            if offline:
                await context.route("**/*", _offline)
            yield _FixtureBrowser(await context.new_page(), browser_version=f"chromium {browser.version}")
        finally:
            await browser.close()


class _QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format: str, *args: Any) -> None:
        pass


@contextlib.contextmanager
def serve_fixtures(directory: Path) -> Iterator[str]:
    """Serves `directory` on 127.0.0.1 (allowed by the socket guard); yields the base URL."""
    handler = functools.partial(_QuietHandler, directory=str(directory))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}"
    finally:
        server.shutdown()
        server.server_close()


@contextlib.asynccontextmanager
async def live_browser(profile_dir: Path, *, headless: bool = False) -> AsyncIterator[_FixtureBrowser]:
    """For live canaries only (marked `live`, never in CI): a real Chromium on a throwaway profile
    over the direct route, launched with the browser worker's options (core.egress)."""
    from heimdall.core.config import BrowserSettings
    from heimdall.core.egress import ResolvedRoute, browser_launch_options

    options = browser_launch_options(ResolvedRoute("direct", None), BrowserSettings(headless=headless))
    async with async_playwright() as pw:
        context = await pw.chromium.launch_persistent_context(str(profile_dir), **options)  # pyright: ignore[reportArgumentType]
        try:
            page = context.pages[0] if context.pages else await context.new_page()
            yield _FixtureBrowser(page, profile="canary/0")
        finally:
            await context.close()
