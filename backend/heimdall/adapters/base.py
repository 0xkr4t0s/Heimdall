"""The adapter contract (04 §3). Adapters import from here, core, the evidence types and
`heimdall.geoint.types` only.

`RunContext` is a Protocol: the job runner provides the real implementation, tests provide fakes.
"""

from __future__ import annotations

import asyncio
import tomllib
from abc import ABC, abstractmethod
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import Any, ClassVar, Literal, Protocol

import httpx
from playwright.async_api import Page
from pydantic import BaseModel, Field

from heimdall.core.egress import ResolvedRoute
from heimdall.core.ratelimit import RateLimit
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

AdapterKind = Literal["api", "tool", "browser", "collector", "ai"]
QUEUES: dict[str, str] = {
    "api": "default",
    "tool": "default",
    "browser": "browser",
    "ai": "ai",
    "collector": "collector",
}


class RateLimitMeta(BaseModel):
    rate: float = 1
    per_seconds: float = 1
    burst: int = 1
    concurrency: int = 1

    def limit(self) -> RateLimit:
        return RateLimit(rate=self.rate, per_seconds=self.per_seconds, burst=self.burst)


class TimeoutsMeta(BaseModel):
    run_s: float = 120  # NFR-003 default for API adapters; browser adapters set 300


class EgressMeta(BaseModel):
    default_route: str = "vpn"


class RetryMeta(BaseModel):
    max_attempts: int = 1
    on: list[str] = Field(default_factory=lambda: ["RateLimited", "SourceUnavailable", "Timeout"])


class AdapterMeta(BaseModel):
    """Loaded from the adapter's adapter.toml (04 §4)."""

    name: str
    version: str
    kind: AdapterKind
    title: str
    inputs: list[str] = Field(default_factory=list)
    outputs: list[str] = Field(default_factory=list)
    # Pivots (GRAPH-007): input kind (`Url`, `Image`, `Video`, `Audio`, `Evidence` or a schema name)
    # → the input field that takes the entity's value. Adapters without it offer no pivots.
    pivot: dict[str, str] = Field(default_factory=dict)
    source_key: str
    enabled_by_default: bool = True
    requires: list[str] = Field(default_factory=list)
    queue: str | None = None  # override, e.g. "media" for heavy tool adapters
    rate_limit: RateLimitMeta = RateLimitMeta()
    timeouts: TimeoutsMeta = TimeoutsMeta()
    egress: EgressMeta = EgressMeta()
    retry: RetryMeta = RetryMeta()
    config: dict[str, Any] = Field(default_factory=dict)  # defaults for HEIMDALL_ADAPTER__<NAME>__<KEY>

    @property
    def queue_name(self) -> str:
        return self.queue or QUEUES[self.kind]


def load_meta(package_file: str) -> AdapterMeta:
    path = Path(package_file).with_name("adapter.toml")
    with path.open("rb") as fh:
        return AdapterMeta.model_validate(tomllib.load(fh))


class Health(BaseModel):
    ok: bool
    detail: str | None = None


class RunSummary(BaseModel):
    message: str = ""
    results: int = 0
    evidence: int = 0
    tool_version: str | None = None


class RateGate(Protocol):
    async def acquire(self) -> None: ...


class BoundLog(Protocol):
    def info(self, event: str, **kw: Any) -> Any: ...
    def warning(self, event: str, **kw: Any) -> Any: ...
    def error(self, event: str, **kw: Any) -> Any: ...


class BrowserSession(Protocol):
    """`ctx.browser` for browser adapters (04 §5): a page in a Chromium on the run's leased profile,
    launched with the run's egress route. The runner owns its lifecycle; adapters never close it."""

    @property
    def page(self) -> Page: ...
    @property
    def profile(self) -> str:
        """ "<source_key>/<n>", for logs."""
        ...

    @property
    def browser_version(self) -> str | None:
        """e.g. "chromium 140.0.7339.16" (NFR-012), for capture manifests."""
        ...


@dataclass(frozen=True)
class LlmImage:
    """A picture for `ctx.llm.structured(prompt, schema, images)` (AI-008): raw bytes of an evidence item or a
    crop, and the label the prompt uses for it. The runner re-encodes it from pixels, so no
    metadata (EXIF GPS, device, times) reaches the model."""

    label: str
    data: bytes


@dataclass(frozen=True)
class LlmReply[T: BaseModel]:
    """What `ctx.llm.structured` returns: the validated output and its provenance (AI-002)."""

    data: T
    provenance: dict[str, str]  # {"provider", "model", "prompt"}: pass it to emit_entity(ai=...)
    # What the provider counted for this call (AI-011), None when it gave no number. The spend
    # ledger already has them; an agent reports them to its investigation's budget.
    input_tokens: int | None = None
    output_tokens: int | None = None


class LlmSession(Protocol):
    """`ctx.llm` for `ai` adapters (ADR-0024): the case's LLM under its `llm_policy` (ADR-0010).
    The runner picks the provider; adapters never import `heimdall.ai` or build a client."""

    async def input_chars(self) -> int | None:
        """Roughly how many characters of prompt the case's model takes, or None when that is far
        beyond any case file (the hosted model). Like `hosted`, fails when the policy allows none."""
        ...

    async def hosted(self) -> bool:
        """True when prompts leave the operator's hardware (the Claude API); raises when the case's
        policy allows no model."""
        ...

    async def vision(self) -> bool:
        """True when the case's model takes images (AI-008); raises when the policy allows none."""
        ...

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
        """Render prompt file `prompt` (`heimdall/ai/prompts/<prompt>.v<N>.md`, the latest version
        unless `version` is given) with `values`, and return output constrained to `schema`.
        `images` (positional) go before the prompt's user text, in order, each re-encoded without metadata;
        a model without vision fails with NotConfigured. Each call takes a rate-limit token."""
        ...


class Citation(BaseModel):
    """Where in an evidence item's text (its `text_content`) a stated value comes from (AI-002)."""

    quote: str
    start: int = Field(ge=0)
    end: int = Field(ge=0)


class FindingStatement(BaseModel):
    """One live statement of a case entity (accepted AI values included, proposals never)."""

    id: int
    prop: str
    prop_type: str
    value: str
    target_caption: str | None = None  # entity-typed values: the caption of the entity named
    origin: str  # adapter | operator | ai (accepted by the operator)
    adapter: str | None = None
    evidence_sha256: str | None = None
    quote: str | None = None  # accepted AI statements: the passage they cite (AI-002)
    last_seen: datetime


class FindingEntity(BaseModel):
    id: str
    entity_schema: str
    caption: str
    statements: list[FindingStatement]
    statements_total: int


class FindingNote(BaseModel):
    id: str
    entity_id: str | None
    text: str
    truncated: bool
    updated_at: datetime


class PivotOption(BaseModel):
    """An adapter run the operator could start from an entity (GRAPH-007) that hasn't run yet in
    this case: `input` is the job input, as `POST /cases/{id}/jobs` takes it."""

    adapter: str
    title: str
    kind: str
    value: str
    input: dict[str, Any]
    entity_id: str
    noisy: bool


class CaseFindings(BaseModel):
    """What `ctx.read_case` returns: the case's current findings, newest change first, for `ai`
    adapters that summarise or suggest (AI-003, AI-004)."""

    case_id: str
    title: str
    brief: str
    entities: list[FindingEntity]
    entities_total: int
    notes: list[FindingNote]
    notes_total: int
    pivots: list[PivotOption]


class MapTile(BaseModel):
    """One imagery tile from the tile service (13 §8): what `ctx.map_tile` returns."""

    source: str
    z: int
    x: int
    y: int
    data: bytes
    mime: str  # image/png | image/jpeg | image/webp
    encoding: str = "image"  # the source's: image | terrarium | mapbox (elevation, 13 §6.3)
    url: str  # the source URL it came from
    fetched_at: datetime  # when the tile service fetched it (it may come from its cache)


class GeointSession(Protocol):
    """What `ai` adapters write to a geolocation investigation of their case (13 §4, GEO-010).

    Clues and candidates are proposals for the operator (AI-001) and carry the model's provenance
    (`ai` = the `LlmReply.provenance`, AI-002). A closed or confirmed investigation refuses writes
    (`ParseError`). Each call streams a `geoint` event so the workspace refreshes."""

    async def add_clues(
        self, investigation_id: str, clues: Sequence[ClueIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        """Propose clues; returns their IDs, in order."""
        ...

    async def add_candidates(
        self, investigation_id: str, candidates: Sequence[CandidateIn], *, ai: Mapping[str, str]
    ) -> list[str]:
        """Propose candidate locations; `supports`/`contradicts` name clues of the investigation."""
        ...

    async def score_candidates(self, investigation_id: str, scores: Sequence[CandidateScore]) -> None:
        """The solver's ranks, score breakdowns and eliminations (MG.6)."""
        ...

    async def add_step(self, investigation_id: str, kind: StepKind, payload: dict[str, Any]) -> int:
        """Append to the trail (not `operator`); returns the step's `seq`."""
        ...

    async def update(
        self,
        investigation_id: str,
        *,
        status: Literal["open", "running", "waiting"] | None = None,
        skills: Sequence[str] | None = None,
        used: Usage | None = None,
    ) -> None:
        """Report progress: status, skills loaded (`id@version`, added to the list), budget used
        (added to what was used before). In a round the agent runtime started, the runtime owns the
        status and counts rounds and tool calls itself, and takes the tokens of `ctx.llm` calls from the
        AI spend ledger (AI-011): there is nothing to report. Only a round that calls no model reports
        `input_tokens` and `output_tokens`; they are ignored when the round's calls are in the ledger."""
        ...

    async def tools(self, investigation_id: str) -> ToolBox:
        """The tools on offer now (13 §6) and what is left of the budget. Only installed adapters that
        are on and in the tool list are offered, each with its input schema and whether it runs
        without asking (`auto`), is an outside tool the operator has allowed (`allowed`), or one whose
        first request waits for the operator (`needed`)."""
        ...

    async def finish_round(
        self, investigation_id: str, *, tool_calls: Sequence[ToolRequest] = (), done: str | None = None
    ) -> None:
        """End this round (13 §4): the tool calls it asks for, or `done` with why (a shortlist, or
        nothing left to try). Only the round the runtime started may call it (`ParseError`
        otherwise). The calls start as jobs after this run has finished; their results are the
        `tool_result` steps the next round reads (`geoint.types.tool_results`). Calling it again in
        the same round replaces what was said before. A round that never calls it asked for nothing."""
        ...


class SkillInfo(BaseModel):
    """One geolocation skill of the operator's pack, as the catalogue lists it (13 §5)."""

    id: str
    version: str
    ref: str  # "<id>@<version>": what a clue records as its skill
    description: str
    clue_types: list[str]
    scene_tags: list[str]
    regions: list[str]
    tools: list[str]
    references: list[str]


class SkillChoice(BaseModel):
    skill: SkillInfo
    reason: Literal["requested", "always", "scene"]
    downweighted: bool  # a Street View technique, and the subject isn't a Street View capture


class SkillSession(Protocol):
    """`ctx.skills` for `ai` adapters (13 §5): the skill registry of the worker, read-only. With no
    pack mounted the catalogue is empty. An unknown skill or reference raises `ParseError`."""

    async def catalogue(self) -> list[SkillInfo]:
        """Every loaded skill, by id."""
        ...

    async def catalogue_text(self) -> str:
        """The block a triage prompt gets: one line per skill, `- id@version: description`."""
        ...

    async def select(
        self,
        scene_tags: Sequence[str],
        *,
        requested: Sequence[str] = (),
        countries: Sequence[str] | None = None,
    ) -> list[SkillChoice]:
        """The skills triage asked for (unknown ids ignored), the always-offered ones and those whose
        scene tags match; region-specific skills drop out once `countries` leaves their regions."""
        ...

    async def render(self, skill_id: str) -> str:
        """A picked skill's instructions, for a round prompt."""
        ...

    async def reference(self, skill_id: str, name: str) -> str:
        """One reference file the skill declares (`references/x.json` or `x.json`)."""
        ...


class RunContext(Protocol):
    @property
    def run_id(self) -> str: ...
    @property
    def case_id(self) -> str: ...
    @property
    def job_id(self) -> str: ...
    @property
    def log(self) -> BoundLog: ...
    @property
    def rate(self) -> RateGate: ...
    @property
    def cancelled(self) -> asyncio.Event: ...
    @property
    def config(self) -> dict[str, Any]: ...

    @property
    def http(self) -> httpx.AsyncClient: ...
    @property
    def browser(self) -> BrowserSession:
        """Browser adapters only; anything else raises NotConfigured."""
        ...

    @property
    def llm(self) -> LlmSession:
        """`ai` adapters only; anything else raises NotConfigured."""
        ...

    @property
    def egress(self) -> ResolvedRoute:
        """The run's egress route. Tool adapters pass it to subprocesses via core.egress.tool_env."""
        ...

    @property
    def scratch_dir(self) -> Path:
        """A private working directory on the evidence filesystem, removed when the run ends."""
        ...

    async def progress(self, pct: float, msg: str) -> None: ...
    async def result(self, r: BaseModel) -> None: ...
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
    ) -> EvidenceRef: ...
    async def map_tile(self, source: str | None, z: int, x: int, y: int) -> MapTile | None:
        """An XYZ tile of a configured imagery source (None: the first configured picture source;
        elevation sources are asked for by name), through the worker's tile service: cached on disk,
        fetched through `core.egress` under the source's own route and rate limit. None when the
        source has no tile there; `NotConfigured` when no such source is configured."""
        ...

    async def read_evidence(self, sha256: str) -> EvidenceFile | None:
        """An existing, non-deleted evidence item of this run's case, or None."""
        ...

    async def read_case(
        self,
        *,
        max_entities: int = 150,
        max_statements: int = 40,
        max_notes: int = 40,
        note_chars: int = 2000,
        pivots: bool = False,
    ) -> CaseFindings:
        """`ai` adapters only (AI-003/004): the case's live graph (the newest `max_entities`
        entities, each with up to `max_statements` live statements; AI proposals and retracted
        values left out) and notes. With `pivots`, also the enabled adapter runs that could start
        from those entities and haven't run in the case yet (noisy ones only when the case allows
        noisy actions)."""
        ...

    async def read_geoint(self, investigation_id: str, *, max_steps: int = 200) -> GeointState:
        """`ai` adapters only (GEO-010): a geolocation investigation of this run's case with all its
        clues and candidates and its newest `max_steps` trail steps. Raises `ParseError` for an
        investigation of another case or none."""
        ...

    @property
    def geoint(self) -> GeointSession:
        """`ai` adapters only; anything else raises NotConfigured."""
        ...

    @property
    def skills(self) -> SkillSession:
        """`ai` adapters only (13 §5); anything else raises NotConfigured."""
        ...

    async def record_archive(self, sha256: str, service: str, entry: dict[str, Any]) -> None:
        """Record a third-party archive copy (EVD-004) in `archive_urls` of an evidence item this
        run captured, e.g. `("internet_archive", {"url": ..., "archived_at": ...})`. Only that
        metadata changes; the blob never does."""
        ...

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
        """Write an entity's statements with this run (and `evidence`, if given) as provenance
        (03 §5) and return its ID. `props` maps FtM property names to a value or a list of values;
        entity-typed properties take IDs returned by earlier emits. `confidence` defaults per
        adapter kind (03 §6). A value the schema can't hold raises `ParseError`, unless
        `on_invalid` is given: then it gets the message and the value is skipped.

        `ai` adapters must pass `ai` (the `LlmReply.provenance`) and should cite each value:
        `citations[prop][value as given]`. Their statements are proposals (AI-001)."""
        ...

    async def needs_human(self, reason: str, timeout_s: int = 600) -> None: ...


class Adapter(ABC):
    """Subclass per adapter. Set `meta`, `Input` and `Result`; implement `run`."""

    meta: ClassVar[AdapterMeta]
    Input: ClassVar[type[BaseModel]]
    Result: ClassVar[type[BaseModel]]

    @abstractmethod
    async def run(self, ctx: RunContext, inp: Any) -> RunSummary: ...

    def noisy(self, inp: Any) -> bool:
        """True when this input makes the run visible to third parties beyond the source itself
        (06 §4, e.g. an archive submission). Such jobs need the case's noisy-actions toggle."""
        return False

    def browser_of(self, inp: Any) -> str | None:
        """For browser adapters that work on another browser adapter's profiles (e.g. warm-up): that
        adapter's name. The run then gets its profile and egress route."""
        return None

    async def healthcheck(self, ctx: RunContext) -> Health:
        return Health(ok=True)
