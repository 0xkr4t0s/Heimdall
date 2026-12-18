"""Geolocation workbench vocabulary and the shapes that cross the run context (13 §3-§5, §7; GEO-010).

The clue types (13 §5.3) and constraint kinds (13 §5.4) are closed lists: the solver (MG.6) and the
skills lint (MG.3) understand exactly these, and adding one is a PR that updates doc 13 too.

This module has no database imports, so `ai` adapters may use it (`ctx.read_geoint`, `ctx.geoint`).
"""

from __future__ import annotations

import re
from collections.abc import Iterable
from datetime import UTC, datetime
from typing import Annotated, Any, Literal, get_args

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

ClueType = Literal[
    "script",
    "language",
    "text",
    "house_number_address",
    "phone_domain_currency",
    "driving_side",
    "road_marking",
    "road_surface",
    "bollard",
    "utility_pole",
    "street_sign",
    "traffic_light",
    "licence_plate",
    "vehicle",
    "architecture",
    "roof",
    "fence_wall",
    "vegetation",
    "crop_agriculture",
    "soil_terrain",
    "coastline_water",
    "mountain_skyline",
    "landmark",
    "brand_business",
    "infrastructure",
    "sun_shadow",
    "weather_season",
    "change_over_time",
    "clothing_people",
    "camera_media",
    "audio",
    "other",
]

SubjectKind = Literal["image", "frame", "video"]
InvestigationStatus = Literal["open", "running", "waiting", "confirmed", "closed"]
Mode = Literal["step", "autopilot"]
ClueStatus = Literal["proposed", "accepted", "rejected"]
CandidateStatus = Literal["proposed", "confirmed", "rejected", "eliminated"]
CandidateOrigin = Literal["ai", "operator", "solver", "tool"]
StepKind = Literal["triage", "round", "tool_call", "tool_result", "operator", "solver", "runtime"]
ClueOrigin = Literal["ai", "operator"]

CLUE_TYPES: tuple[str, ...] = get_args(ClueType)
SUBJECT_KINDS: tuple[str, ...] = get_args(SubjectKind)
INVESTIGATION_STATUSES: tuple[str, ...] = get_args(InvestigationStatus)
MODES: tuple[str, ...] = get_args(Mode)
CLUE_ORIGINS: tuple[str, ...] = get_args(ClueOrigin)
CANDIDATE_ORIGINS: tuple[str, ...] = get_args(CandidateOrigin)
CLUE_STATUSES: tuple[str, ...] = get_args(ClueStatus)
CANDIDATE_STATUSES: tuple[str, ...] = get_args(CandidateStatus)
STEP_KINDS: tuple[str, ...] = get_args(StepKind)

_ISO2 = re.compile(r"^[A-Z]{2}$")
_SKILL_REF = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*@\d+\.\d+\.\d+$")
_SHA256 = r"^[0-9a-f]{64}$"
_ULID = r"^[0-9A-HJKMNP-TV-Z]{26}$"


# ---------- GeoJSON ----------

Position = Annotated[list[float], Field(min_length=2, max_length=3)]


def _check_position(p: list[float]) -> None:
    lon, lat = p[0], p[1]
    if not (-180.0 <= lon <= 180.0 and -90.0 <= lat <= 90.0):
        raise ValueError(f"position out of range (lon, lat): {p}")


def _check_ring(ring: list[list[float]]) -> None:
    if len(ring) < 4 or ring[0][:2] != ring[-1][:2]:
        raise ValueError("a polygon ring needs at least 4 positions and must be closed")
    for p in ring:
        _check_position(p)


class Point(BaseModel):
    model_config = ConfigDict(extra="forbid")
    type: Literal["Point"]
    coordinates: Position

    @field_validator("coordinates")
    @classmethod
    def _range(cls, v: list[float]) -> list[float]:
        _check_position(v)
        return v


class Polygon(BaseModel):
    model_config = ConfigDict(extra="forbid")
    type: Literal["Polygon"]
    coordinates: Annotated[list[list[Position]], Field(min_length=1, max_length=100)]

    @field_validator("coordinates")
    @classmethod
    def _rings(cls, v: list[list[list[float]]]) -> list[list[list[float]]]:
        for ring in v:
            _check_ring(ring)
        return v


class MultiPolygon(BaseModel):
    model_config = ConfigDict(extra="forbid")
    type: Literal["MultiPolygon"]
    coordinates: Annotated[list[list[list[Position]]], Field(min_length=1, max_length=500)]

    @field_validator("coordinates")
    @classmethod
    def _rings(cls, v: list[list[list[list[float]]]]) -> list[list[list[list[float]]]]:
        for polygon in v:
            for ring in polygon:
                _check_ring(ring)
        return v


Geometry = Annotated[Point | Polygon | MultiPolygon, Field(discriminator="type")]
"""What a candidate or a `within` constraint may be (GeoJSON, WGS 84 lon/lat)."""
Area = Annotated[Polygon | MultiPolygon, Field(discriminator="type")]


# ---------- constraints (13 §5.4) ----------


def _iso2_set(v: list[str]) -> list[str]:
    out = [c.strip().upper() for c in v]
    bad = [c for c in out if not _ISO2.match(c)]
    if bad:
        raise ValueError(f"not ISO 3166-1 alpha-2 codes: {bad}")
    return sorted(set(out))


class CountryIn(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["country_in"]
    value: Annotated[list[str], Field(min_length=1, max_length=260)]

    @field_validator("value")
    @classmethod
    def _codes(cls, v: list[str]) -> list[str]:
        return _iso2_set(v)


class CountryNotIn(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["country_not_in"]
    value: Annotated[list[str], Field(min_length=1, max_length=260)]

    @field_validator("value")
    @classmethod
    def _codes(cls, v: list[str]) -> list[str]:
        return _iso2_set(v)


class Within(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["within"]
    value: Area


class NotWithin(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["not_within"]
    value: Area


class LatBand(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["lat_band"]
    value: Annotated[list[float], Field(min_length=2, max_length=2)]

    @field_validator("value")
    @classmethod
    def _band(cls, v: list[float]) -> list[float]:
        lo, hi = v
        if not (-90.0 <= lo <= hi <= 90.0):
            raise ValueError("lat_band is [min, max] with -90 <= min <= max <= 90")
        return v


class Biome(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["biome"]
    value: Annotated[list[Annotated[int, Field(ge=1, le=14)]], Field(min_length=1, max_length=14)]
    """WWF terrestrial ecoregion biome codes (1-14)."""


class FeatureFilter(BaseModel):
    model_config = ConfigDict(extra="forbid")
    tags: Annotated[dict[str, str | None], Field(min_length=1, max_length=10)]
    """OSM tags; `None` means the key with any value (`{"amenity": "place_of_worship", "name": None}`)."""
    distance_m: Annotated[float, Field(gt=0, le=50_000)] = 200.0


class NearFeatureValue(FeatureFilter):
    co_occurs: Annotated[list[FeatureFilter], Field(max_length=5)] = []
    """Other features that must be within their `distance_m` of the same place."""


class NearFeature(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["near_feature"]
    value: NearFeatureValue


class SunValue(BaseModel):
    model_config = ConfigDict(extra="forbid")
    azimuth_deg: Annotated[float, Field(ge=0, lt=360)]
    elevation_deg: Annotated[float, Field(ge=-90, le=90)] | None = None
    tolerance_deg: Annotated[float, Field(gt=0, le=90)] = 10.0
    time_from: datetime | None = None
    time_to: datetime | None = None

    @model_validator(mode="after")
    def _window(self) -> SunValue:
        if self.time_from and self.time_to and _as_utc(self.time_from) > _as_utc(self.time_to):
            raise ValueError("sun: time_from is after time_to")
        return self


class Sun(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["sun"]
    value: SunValue


class DrivingSide(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["driving_side"]
    value: Literal["left", "right"]


def _as_utc(t: datetime) -> datetime:
    """A time without a zone is read as UTC."""
    return t if t.tzinfo else t.replace(tzinfo=UTC)


class TimeRangeValue(BaseModel):
    model_config = ConfigDict(extra="forbid")
    earliest: datetime | None = None
    latest: datetime | None = None

    @model_validator(mode="after")
    def _one(self) -> TimeRangeValue:
        if self.earliest is None and self.latest is None:
            raise ValueError("time_range needs earliest, latest or both")
        if self.earliest and self.latest and _as_utc(self.earliest) > _as_utc(self.latest):
            raise ValueError("time_range: earliest is after latest")
        return self


class TimeRange(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["time_range"]
    value: TimeRangeValue


class ViewpointValue(BaseModel):
    model_config = ConfigDict(extra="forbid")
    point: Position
    heading_deg: Annotated[float, Field(ge=0, lt=360)]
    tolerance_deg: Annotated[float, Field(gt=0, le=180)] = 15.0
    fov_deg: Annotated[float, Field(gt=0, le=360)] | None = None

    @field_validator("point")
    @classmethod
    def _range(cls, v: list[float]) -> list[float]:
        _check_position(v)
        return v


class Viewpoint(BaseModel):
    model_config = ConfigDict(extra="forbid")
    kind: Literal["viewpoint"]
    value: ViewpointValue


CONSTRAINT_KINDS = (
    "country_in",
    "country_not_in",
    "within",
    "not_within",
    "lat_band",
    "biome",
    "near_feature",
    "sun",
    "driving_side",
    "time_range",
    "viewpoint",
)

Constraint = Annotated[
    CountryIn
    | CountryNotIn
    | Within
    | NotWithin
    | LatBand
    | Biome
    | NearFeature
    | Sun
    | DrivingSide
    | TimeRange
    | Viewpoint,
    Field(discriminator="kind"),
]
"""One thing a clue implies about where the picture is (13 §5.4)."""

Bbox = Annotated[list[Annotated[float, Field(ge=0, le=1)]], Field(min_length=4, max_length=4)]


def _check_bbox(v: list[float] | None) -> list[float] | None:
    if v is not None and not (v[0] < v[2] and v[1] < v[3]):
        raise ValueError("bbox is [x0, y0, x1, y1] normalised, with x0 < x1 and y0 < y1")
    return v


def _check_skill(v: str | None) -> str | None:
    if v is not None and not _SKILL_REF.match(v):
        raise ValueError("skill is <skill-id>@<semver>, e.g. road-markings@1.0.0")
    return v


# ---------- writes ----------


class ClueIn(BaseModel):
    """A clue to add (13 §3). Operator clues come in through the API, AI clues through `ctx.geoint`."""

    model_config = ConfigDict(extra="forbid")
    type: ClueType
    value: dict[str, Any] = Field(default_factory=dict)
    """Structured reading, e.g. `{"text": "Ulica Długa"}` or `{"style": "yellow centre line"}`."""
    summary: str = Field(default="", max_length=500)
    """One line a person reads in the trail."""
    bbox: Bbox | None = None
    frame_sha256: str | None = Field(default=None, pattern=_SHA256)
    confidence: float = Field(default=0.5, ge=0, le=1)
    constraints: list[Constraint] = Field(default_factory=list, max_length=20)
    skill: str | None = None
    evidence_sha256: str | None = Field(default=None, pattern=_SHA256)
    """A crop or other evidence the clue was read from."""

    @field_validator("bbox")
    @classmethod
    def _bbox(cls, v: list[float] | None) -> list[float] | None:
        return _check_bbox(v)

    @field_validator("skill")
    @classmethod
    def _skill(cls, v: str | None) -> str | None:
        return _check_skill(v)


class CandidateIn(BaseModel):
    """A proposed location (13 §3): a point with an uncertainty radius, or an area."""

    model_config = ConfigDict(extra="forbid")
    geom: Geometry
    radius_m: float | None = Field(default=None, gt=0, le=5_000_000)
    label: str = Field(default="", max_length=300)
    confidence: float = Field(default=0.5, ge=0, le=1)
    supports: list[str] = Field(default_factory=list, max_length=100)
    contradicts: list[str] = Field(default_factory=list, max_length=100)
    """Clue IDs of this investigation."""
    reasoning: str = Field(default="", max_length=4000)


class CandidateScore(BaseModel):
    """The solver's verdict on one candidate (MG.6): rank and score breakdown, or elimination."""

    model_config = ConfigDict(extra="forbid")
    id: str
    rank: int | None = None
    score: float | None = None
    score_parts: dict[str, float] = Field(default_factory=dict)
    eliminated_by: str | None = Field(default=None, max_length=300)
    """Set to eliminate the candidate: the constraint that ruled it out, as the solver writes it,
    `<clue id>#<position in the clue's constraints>:<kind>`."""


class Usage(BaseModel):
    """Budget used so far; adapters add to it, never subtract."""

    model_config = ConfigDict(extra="forbid")
    rounds: int = Field(default=0, ge=0)
    tool_calls: int = Field(default=0, ge=0)
    input_tokens: int = Field(default=0, ge=0)
    output_tokens: int = Field(default=0, ge=0)


class Budget(BaseModel):
    """Per-investigation limits (13 §4); defaults from `HEIMDALL_GEOINT__*`."""

    model_config = ConfigDict(extra="forbid")
    max_rounds: int = Field(ge=1, le=100)
    max_tool_calls: int = Field(ge=0, le=500)
    max_input_tokens: int = Field(ge=1000, le=20_000_000)


# ---------- the agent runtime (13 §4, §6; GEO-011, GEO-014) ----------

Phase = Literal["idle", "round", "tools"]
"""What the runtime has in flight: nothing, a round's run, or a round's tool calls."""
WaitReason = Literal[
    "step",  # step mode (or "Next round"): the round is over, the operator starts the next
    "done",  # the round said it has a shortlist, or nothing left to try
    "paused",
    "outside_tools",  # calls are held until the operator allows outside tools, or goes on without
    "budget.rounds",
    "budget.tool_calls",
    "budget.input_tokens",
    "round_failed",
]
OutsideTools = Literal["ask", "allowed", "declined"]
ToolApproval = Literal["auto", "allowed", "needed"]
CallState = Literal["requested", "held", "running"]
ToolStatus = Literal["succeeded", "failed", "cancelled", "refused"]

MAX_CALLS_PER_ROUND = 20


class ToolRequest(BaseModel):
    """One tool call a round asks for through `ctx.geoint.finish_round` (13 §6). `tool` is the name
    of an adapter on offer (`ctx.geoint.tools`), `input` what that adapter's job takes."""

    model_config = ConfigDict(extra="forbid")
    tool: str = Field(min_length=1, max_length=80)
    input: dict[str, Any] = Field(default_factory=dict)
    reason: str = Field(default="", max_length=1000)
    """Why the agent wants it; shown in the trail and next to the approval prompt."""


class ToolCall(BaseModel):
    """A call of the current round that isn't finished yet (finished ones are `tool_result` steps)."""

    id: str  # "<round>.<n>"
    round: int
    tool: str
    input: dict[str, Any]
    reason: str = ""
    outside: bool = False
    """It leaves a trace outside the machine, so it needs the investigation's one approval."""
    state: CallState = "requested"
    job_id: str | None = None
    requested_by: str | None = None  # the round's run


class Wait(BaseModel):
    reason: WaitReason
    detail: str = ""
    tools: list[str] = Field(default_factory=list[str])
    """`outside_tools`: the tools the held calls would run."""
    since: datetime


class AgentState(BaseModel):
    """`investigation.agent`: where the agent runtime is (13 §4). Only the runtime writes it, with the
    investigation row locked; clients read it to show what is running and why it stopped."""

    model_config = ConfigDict(extra="ignore")
    round: int = 0
    """Rounds the runtime has started; the newest is `round_job_id`'s."""
    phase: Phase = "idle"
    round_job_id: str | None = None
    once: bool = False
    """Started with "Next round": wait after this round even on autopilot."""
    paused: bool = False
    calls: list[ToolCall] = Field(default_factory=list[ToolCall])
    budget_stop: bool = False
    """A call of this round was refused because the tool-call budget is used up."""
    done: str | None = None
    """Why the newest round said it was done, if it did."""
    wait: Wait | None = None
    outside_tools: OutsideTools = "ask"
    outside_tools_allowed_at: datetime | None = None
    ledger_input_tokens: int = 0
    ledger_output_tokens: int = 0
    """How much of the AI spend ledger (AI-011) for this investigation's jobs is already counted in
    `used`; the runtime adds what the ledger has gained since each time it looks."""


class ToolOffer(BaseModel):
    """A tool the agent may ask for now: an installed adapter that is on and in the tool list (13 §6)."""

    tool: str
    title: str
    approval: ToolApproval
    """`auto`: runs without asking. `allowed`: an outside tool the operator has allowed for this
    investigation. `needed`: an outside tool; the first request waits for the operator."""
    input_schema: dict[str, Any]


class ToolBox(BaseModel):
    """What `ctx.geoint.tools` returns: the tools on offer and what is left of the budget."""

    round: int
    mode: str
    tools: list[ToolOffer]
    outside_tools: OutsideTools
    rounds_left: int
    tool_calls_left: int
    input_tokens_left: int


class ToolEvidence(BaseModel):
    sha256: str
    mime: str
    size: int


class ToolResult(BaseModel):
    """How one tool call ended: the payload of its `tool_result` step, which the next round reads
    (`tool_results(state.steps, round=n)`). A call that never became a job is `refused`, with why."""

    call_id: str
    round: int
    tool: str
    input: dict[str, Any]
    reason: str = ""
    status: ToolStatus
    detail: str = ""
    """The error message, or why the call was refused or cancelled."""
    error_class: str | None = None
    summary: str = ""
    results: list[dict[str, Any]] = Field(default_factory=list[dict[str, Any]])
    """The run's results as `{kind, payload}`; a long payload is cut to `{kind, truncated, text}`."""
    results_total: int = 0
    evidence: list[ToolEvidence] = Field(default_factory=list[ToolEvidence])
    """What the run captured; read it with `ctx.read_evidence`."""
    evidence_total: int = 0
    job_id: str | None = None
    run_id: str | None = None


def tool_results(steps: Iterable[StepView], *, round: int | None = None) -> list[ToolResult]:
    """The tool results among `steps` (oldest first), of round `round` when given."""
    out: list[ToolResult] = []
    for st in steps:
        if st.kind != "tool_result":
            continue
        result = ToolResult.model_validate(st.payload)
        if round is None or result.round == round:
            out.append(result)
    return out


# ---------- solver (13 §4.1, MG.6) ----------


class FeatureHits(BaseModel):
    """What a feature search (`geo_overpass`) found for one `near_feature` constraint. The solver
    keeps a candidate that is within the constraint's distance of a hit, or outside `searched`."""

    model_config = ConfigDict(extra="forbid")
    value: NearFeatureValue
    """The constraint's value as searched; hits belong to every constraint with the same value."""
    searched: Area
    """The area the search covered. Nothing is known outside it."""
    points: Annotated[list[Position], Field(max_length=10_000)] = []
    """Where the feature (with its co-occurring features) was found, as lon/lat."""
    truncated: bool = False
    """The search hit its result cap: the hits aren't complete, so they rule nothing out."""

    @field_validator("points")
    @classmethod
    def _range(cls, v: list[list[float]]) -> list[list[float]]:
        for p in v:
            _check_position(p)
        return v


class SolverFacts(BaseModel):
    """Tool output the solver needs, carried as `solver` in a `tool_result` step's payload."""

    model_config = ConfigDict(extra="forbid")
    near_feature: Annotated[list[FeatureHits], Field(max_length=50)] = []


ConstraintRole = Literal["enforced", "soft", "set_aside", "unresolved", "invalid"]


class SolverConstraint(BaseModel):
    """How the solver used one constraint of one clue."""

    ref: str
    """`<clue id>#<position in the clue's constraints>`."""
    clue_id: str
    index: int
    kind: str
    role: ConstraintRole
    """`enforced` shapes the space and eliminates; `soft` only lowers scores; `set_aside` lost a
    conflict; `unresolved` waits for tool output or a time window; `invalid` could not be read."""
    weight: float
    note: str = ""


class SolverConflict(BaseModel):
    """Two constraints that leave nowhere (or no time) when combined."""

    a: str
    b: str
    """Constraint refs: `b` could not be combined with what stood before it; `a` is what it clashes with."""
    what: Literal["space", "time"]
    pairwise: bool
    """True when the two exclude each other on their own; false when it takes the constraints
    applied before `a` as well."""


class SolverSpace(BaseModel):
    constrained: bool
    """False while no enforced constraint narrows the space (it is the whole world)."""
    empty: bool
    bbox: list[float] | None = None
    """West, south, east, north in degrees; west > east crosses the antimeridian."""
    area_km2: float | None = None
    country_count: int | None = None
    """How many ISO codes the space still touches; None while unconstrained."""
    countries: list[str] | None = None
    """Those codes, when there are at most 100 of them."""


class SolverTime(BaseModel):
    earliest: datetime | None = None
    latest: datetime | None = None
    empty: bool = False


class SolverElimination(BaseModel):
    id: str
    """The candidate."""
    by: str
    """The constraint ref that ruled it out."""
    clue_id: str
    kind: str


class SolverRanked(BaseModel):
    id: str
    rank: int
    score: float


class SolverSummary(BaseModel):
    """One solver pass (13 §4.1): the payload of a `solver` step and `GeointState.solver`."""

    digest: str
    """SHA-256 of the outcome; equal digests mean nothing changed."""
    text: str
    """One line for the trail."""
    constraints: list[SolverConstraint]
    conflicts: list[SolverConflict]
    space: SolverSpace
    time: SolverTime | None = None
    candidates: int
    """Candidates in play: all but those the operator rejected or confirmed."""
    ranked: list[SolverRanked]
    """Best first; at most 50."""
    eliminated: list[SolverElimination]
    """Every candidate currently ruled out; at most 500."""
    newly_eliminated: list[str] = []
    restored: list[str] = []
    """Candidates this pass ruled out, and candidates it brought back (set when the pass is stored)."""


# ---------- reads ----------


class ClueView(BaseModel):
    id: str
    investigation_id: str
    frame_sha256: str | None
    type: str
    value: dict[str, Any]
    summary: str
    bbox: list[float] | None
    origin: str
    status: str
    confidence: float
    constraints: list[dict[str, Any]]
    skill: str | None
    run_id: str | None
    evidence_sha256: str | None
    ai_meta: dict[str, Any] | None
    created_at: datetime
    decided_at: datetime | None


class CandidateView(BaseModel):
    id: str
    investigation_id: str
    geom: dict[str, Any]
    radius_m: float | None
    label: str
    reasoning: str
    rank: int | None
    score: float | None
    score_parts: dict[str, Any]
    confidence: float
    status: str
    eliminated_by: str | None
    supports: list[str]
    contradicts: list[str]
    origin: str
    run_id: str | None
    ai_meta: dict[str, Any] | None
    entity_id: str | None
    created_at: datetime
    decided_at: datetime | None


class StepView(BaseModel):
    id: int
    investigation_id: str
    seq: int
    kind: str
    payload: dict[str, Any]
    run_id: str | None
    job_id: str | None
    ts: datetime


class InvestigationView(BaseModel):
    id: str
    case_id: str
    subject_sha256: str
    subject_kind: str
    title: str
    status: str
    mode: str
    budget: dict[str, Any]
    used: dict[str, Any]
    skills: list[str]
    agent: AgentState = Field(default_factory=AgentState)
    created_at: datetime
    updated_at: datetime


class GeointState(BaseModel):
    """What `ctx.read_geoint` returns: one investigation with its clues and candidates (all of them,
    oldest first) and its newest steps, oldest first."""

    investigation: InvestigationView
    clues: list[ClueView]
    candidates: list[CandidateView]
    steps: list[StepView]
    steps_total: int
    solver: SolverSummary | None = None
    """The newest solver pass (13 §4.1); None before the first."""
