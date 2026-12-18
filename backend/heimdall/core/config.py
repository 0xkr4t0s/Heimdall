"""Settings (02 §7): environment variables prefixed HEIMDALL_, nested with "__".

Per-adapter overrides use HEIMDALL_ADAPTER__<NAME>__<KEY>; see adapters.registry.
Secrets are SecretStr so logging and serialisation never reveal them (06 §7).
"""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path
from typing import Literal

from pydantic import BaseModel, Field, SecretStr
from pydantic_settings import BaseSettings, SettingsConfigDict


class EgressRoute(BaseModel):
    """One named egress route (06 §2). An empty proxy means a direct connection.

    `locale` and `timezone` describe the exit location; browser contexts on this route use them
    (06 §3) instead of the browser defaults.
    """

    proxy: str | None = None
    locale: str | None = None  # BCP 47, e.g. "de-DE"
    timezone: str | None = None  # IANA, e.g. "Europe/Berlin"


class DatabaseSettings(BaseModel):
    # Runtime role (no UPDATE/DELETE on the audit log) and the owner role used for migrations.
    url: SecretStr = SecretStr("postgresql+asyncpg://heimdall_app:heimdall_app@127.0.0.1:5432/heimdall")
    migration_url: SecretStr | None = None
    app_role: str = "heimdall_app"
    pool_size: int = 10


class AuthSettings(BaseModel):
    session_idle_hours: int = 12
    cookie_secure: bool = False  # True when served over HTTPS (e.g. Tailscale serve)
    login_max_failures: int = 5
    login_window_s: int = 900


class BrowserSettings(BaseModel):
    """Browser worker (04 §5, M1.4). Profiles live in /profiles/<source_key>/<n>."""

    profiles_dir: Path = Path("/profiles")
    headless: bool = False  # headed in Xvfb in production (04 §5.1); tests run headless
    sandbox: bool = True  # Chromium's sandbox (06 §8)
    locale: str = "en-US"  # used when the egress route sets none
    timezone: str = "UTC"
    viewport_width: int = 1440
    viewport_height: int = 900
    recycle_every_runs: int = 200  # fresh profile after this many runs
    recycle_after_failures: int = 3  # ... or this many failures in a row (Blocked recycles at once)
    archive_keep_days: int = 7  # recycled profiles are kept this long (10-runbook §6)
    lease_wait_s: float = 30.0  # how long a run waits for a free profile
    vnc_port: int = 5900  # x11vnc on the worker's Xvfb display (M1.4b live view)
    live_view_host: str | None = None  # how the API reaches this worker; default: the container's IP


class ModelPrice(BaseModel):
    """USD per million tokens, for showing cost and for dollar caps (AI-011)."""

    input: float = Field(ge=0)
    output: float = Field(ge=0)


class AiSettings(BaseModel):
    """LLM providers (ADR-0010, AI-006). A case's `llm_policy` picks between them.

    `model` is the hosted (Anthropic Claude API) model ID; upgrading it is a config change gated by the
    AI eval (08 §6). Ollama runs on the operator's own hardware and is used for `local_only` cases and
    for embeddings.
    """

    model: str = "claude-opus-5-5"
    anthropic_api_key: SecretStr | None = None
    effort: Literal["low", "medium", "high", "xhigh", "max"] = "high"
    max_tokens: int = 16000
    timeout_s: float = 300.0
    route: str = "direct"  # egress route for the hosted API (06 §2)
    refusal_fallback: bool = True  # server-side fallback model when the requested one declines

    ollama_url: str | None = None  # e.g. http://ollama:11434; unset = no local model
    ollama_model: str = "llama3.1:8b"
    ollama_embed_model: str = "nomic-embed-text"
    # Local model for prompts with images (AI-008), e.g. "qwen2.5vl:7b"; unset = local cases can't
    # send images, and vision tasks fail with NotConfigured under `local_only`.
    ollama_vision_model: str | None = None
    ollama_timeout_s: float = 600.0
    # Context window asked of Ollama, prompt and output together. Ollama's own default is a few
    # thousand tokens and it silently cuts longer prompts, so it is always sent (ADR-0026).
    ollama_num_ctx: int = 32768

    # Spend caps (AI-011), used until limits are saved in Settings, which then win whole. Unset = no
    # cap. They count hosted calls only: per case over its lifetime, and per UTC day over all cases,
    # in tokens (input + output) or US dollars. Dollar caps need the model's price in `prices`
    # (HEIMDALL_AI__PRICES='{"claude-opus-5-5": {"input": 5, "output": 25}}', USD per million tokens).
    cap_case_tokens: int | None = Field(default=None, ge=0)
    cap_day_tokens: int | None = Field(default=None, ge=0)
    cap_case_usd: float | None = Field(default=None, ge=0)
    cap_day_usd: float | None = Field(default=None, ge=0)
    prices: dict[str, ModelPrice] = Field(default_factory=dict)


class FusionSettings(BaseModel):
    """Reverse-search fusion (MV-004/005, 04 §5.5): the score is
    `engine_weight·engines + frame_weight·frames + exact_match_bonus`. Changing a default changes the
    golden set (tests/unit/fusion_golden.json, 08 §3)."""

    engine_weight: float = 2.0
    frame_weight: float = 1.0
    exact_match_bonus: float = 2.0
    phash_max_distance: int = 6  # thumbnails this close (Hamming bits) are the same picture


# 13 §6: the tools that send nothing about the case to a third party. A trailing `*` matches a prefix.
DEFAULT_AUTO_TOOLS = (
    "media_crop", "media_ocr", "media_metadata", "media_keyframes", "media_transcribe", "geo_overpass",
    "geo_nominatim", "geo_suncalc", "geo_streetlevel", "geo_streetview", "geo_tiles", "geo_terrain",
    "geo_satellite_history", "geo_match",
)  # fmt: skip


class GeointSettings(BaseModel):
    """Geolocation workbench (docs/13-geolocation.md). Each new investigation's default budget (13 §4);
    the operator can change it per investigation. Heimdall ships no skills: the operator's skill pack is
    mounted into the AI worker at `extra_skills_dir` (ADR-0029), and can change without a release.
    A package that fails the lint is skipped and logged.

    `auto_tools` are the tools the agent runs without asking (13 §6); every other tool on offer is an
    outside tool and needs the operator's one approval per investigation. Set it as a JSON list, e.g.
    `HEIMDALL_GEOINT__AUTO_TOOLS='["media_crop", "geo_*"]'`. `agent_adapter` is the `ai` adapter that
    runs a round."""

    max_rounds: int = 8
    max_tool_calls: int = 30
    max_input_tokens: int = 400_000
    extra_skills_dir: Path | None = None
    auto_tools: list[str] = Field(default_factory=lambda: list(DEFAULT_AUTO_TOOLS))
    agent_adapter: str = "ai_geolocate"


class ImagerySource(BaseModel):
    """One XYZ imagery source for the map (13 §8). The worker's tile service fetches its tiles through
    `route` and caches them; the API serves them from that cache and never calls out itself."""

    url: str  # template with {z}, {x}, {y}, e.g. https://tiles.example.org/{z}/{y}/{x}.jpg
    title: str = ""
    attribution: str = ""
    min_zoom: int = Field(default=0, ge=0, le=24)
    max_zoom: int = Field(default=19, ge=0, le=24)
    route: str = "vpn"
    rate: float = 2.0  # requests per second, shared by every worker (NFR-005)
    burst: int = 4
    max_bytes: int = 2_000_000  # a tile bigger than this is refused (06 §8)
    refresh_days: float = 30.0  # cached tiles older than this are fetched again
    # What the tiles hold. `image`: pictures for the map. `terrarium` or `mapbox` (Terrain-RGB):
    # heights packed into lossless RGB tiles, an elevation source for `geo_terrain` (13 §6.3); the
    # map doesn't offer those as a layer.
    encoding: Literal["image", "terrarium", "mapbox"] = "image"


class MapSettings(BaseModel):
    """The map (13 §8, MG.4): a local Protomaps basemap and optional imagery sources.

    `dir` defaults to `<evidence_dir>/map`. It holds `basemap.pmtiles`, `basemap.json` (what was
    fetched), `assets/` (label fonts and sprites) and `tiles/` (the imagery cache); none of it is
    evidence.
    """

    dir: Path | None = None
    route: str = "vpn"  # egress route for `heimdall map fetch-basemap`
    builds_url: str = "https://build-metadata.protomaps.dev/builds.json"
    build_base_url: str = "https://build.protomaps.com/"
    assets_url: str = "https://raw.githubusercontent.com/protomaps/basemaps-assets/main"
    fontstacks: list[str] = Field(
        default_factory=lambda: ["Noto Sans Regular", "Noto Sans Medium", "Noto Sans Italic"]
    )
    sprites: list[str] = Field(default_factory=lambda: ["light", "dark"])
    world_zoom: int = Field(default=6, ge=0, le=10)  # the whole world down to this zoom
    max_zoom: int = Field(default=15, ge=0, le=15)  # inside --bbox, down to this zoom
    max_tiles: int = 400_000  # an extract that would hold more tiles is refused
    imagery: dict[str, ImagerySource] = Field(default_factory=dict)
    tile_wait_s: float = 20.0  # how long the API waits for the tile service on a cache miss


class Settings(BaseSettings):
    model_config = SettingsConfigDict(
        env_prefix="HEIMDALL_",
        env_nested_delimiter="__",
        env_file=None,
        extra="ignore",
    )

    env: str = "dev"
    log_level: str = "INFO"
    log_json: bool = True

    db: DatabaseSettings = DatabaseSettings()
    redis_url: SecretStr = SecretStr("redis://127.0.0.1:6379/0")
    # Encrypts keys entered in Settings (core.vault, ADR-0028); `heimdall secrets-key` makes one.
    secrets_key: SecretStr | None = None
    evidence_dir: Path = Path("/evidence")
    web_dist: Path | None = None  # built SPA served by the API, if present

    auth: AuthSettings = AuthSettings()
    browser: BrowserSettings = BrowserSettings()
    ai: AiSettings = AiSettings()
    fusion: FusionSettings = FusionSettings()
    geoint: GeointSettings = GeointSettings()
    map: MapSettings = MapSettings()

    egress_routes: dict[str, EgressRoute] = Field(
        default_factory=lambda: {"direct": EgressRoute()},
        validation_alias="HEIMDALL_EGRESS__ROUTES",
    )

    upload_max_bytes_video: int = 4 * 1024**3
    upload_max_bytes_other: int = 100 * 1024**2

    @property
    def map_dir(self) -> Path:
        return self.map.dir or self.evidence_dir / "map"


@lru_cache(maxsize=1)
def get_settings() -> Settings:
    return Settings()
