//! Settings (02 §7): environment variables prefixed `HEIMDALL_`, nested with `__`, under the same
//! names and with the same defaults as the Python backend, so one `.env` file serves both.
//!
//! A value is read by the type of its field: `HEIMDALL_DB__POOL_SIZE=20` is a number,
//! `HEIMDALL_LOG_JSON=no` a bool, and a map, list or whole section takes JSON
//! (`HEIMDALL_AI__PRICES='{"claude-opus-5-6": {"input": 4, "output": 20}}'`). A field inside a map
//! can also be set on its own (`HEIMDALL_MAP__IMAGERY__AERIAL__URL=...`). Names are matched in any
//! case, unknown variables are ignored, and `HEIMDALL_ADAPTER__<NAME>__<KEY>` belongs to the
//! adapter registry. Secrets are [`Secret`], so logging and serialisation never reveal them (06 §7).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::lenient::{Lenient, LenientError};
use crate::secret::Secret;

const PREFIX: &str = "heimdall_";
const NESTED: &str = "__";

/// A setting that can't be read. It names the variable and what was expected, never the value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{variable}: {message}")]
pub struct ConfigError {
    /// The variable that sets the field, e.g. `HEIMDALL_DB__POOL_SIZE`.
    pub variable: String,
    pub message: String,
}

impl ConfigError {
    fn at(path: &[&str], message: impl Into<String>) -> Self {
        let mut path: Vec<String> = path.iter().map(|part| (*part).to_owned()).collect();
        if path.first().is_some_and(|first| first == "egress_routes") {
            path.splice(0..1, ["egress".to_owned(), "routes".to_owned()]);
        }
        Self { variable: format!("HEIMDALL_{}", path.join(NESTED).to_uppercase()), message: message.into() }
    }
}

impl From<LenientError> for ConfigError {
    fn from(err: LenientError) -> Self {
        let path: Vec<&str> = err.path.iter().map(String::as_str).collect();
        Self::at(&path, err.message)
    }
}

/// One named egress route (06 §2). No proxy means a direct connection.
///
/// `locale` and `timezone` describe the exit location; browser contexts on this route use them
/// (06 §3) instead of the browser defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EgressRoute {
    pub proxy: Option<String>,
    /// BCP 47, e.g. `de-DE`.
    pub locale: Option<String>,
    /// IANA, e.g. `Europe/Berlin`.
    pub timezone: Option<String>,
}

/// The runtime role (no UPDATE/DELETE on the audit log) and the owner role used for migrations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseSettings {
    pub url: Secret,
    pub migration_url: Option<Secret>,
    pub app_role: String,
    pub pool_size: u32,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            url: Secret::new("postgresql://heimdall_app:heimdall_app@127.0.0.1:5432/heimdall"),
            migration_url: None,
            app_role: "heimdall_app".to_owned(),
            pool_size: 10,
        }
    }
}

impl DatabaseSettings {
    /// The runtime URL as the Postgres driver takes it.
    pub fn connect_url(&self) -> Secret {
        Secret::new(driver_url(self.url.expose()))
    }

    /// The owner URL for migrations; the runtime URL when none is set.
    pub fn migration_connect_url(&self) -> Secret {
        match &self.migration_url {
            Some(url) if !url.is_empty() => Secret::new(driver_url(url.expose())),
            _ => self.connect_url(),
        }
    }
}

/// The Python backend's URLs name its driver in the scheme (`postgresql+asyncpg://`). The same
/// `.env` file must work here, so the driver part is dropped.
fn driver_url(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match scheme.split_once('+') {
            Some((base, _driver)) => format!("{base}://{rest}"),
            None => url.to_owned(),
        },
        None => url.to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthSettings {
    pub session_idle_hours: u32,
    /// True when served over HTTPS (e.g. Tailscale serve).
    pub cookie_secure: bool,
    pub login_max_failures: u32,
    pub login_window_s: u64,
}

impl Default for AuthSettings {
    fn default() -> Self {
        Self { session_idle_hours: 12, cookie_secure: false, login_max_failures: 5, login_window_s: 900 }
    }
}

/// Browser worker (04 §5). Profiles live in `/profiles/<source_key>/<n>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    pub profiles_dir: PathBuf,
    /// Headed in Xvfb in production (04 §5.1); tests run headless.
    pub headless: bool,
    /// Chromium's sandbox (06 §8).
    pub sandbox: bool,
    /// Used when the egress route sets none.
    pub locale: String,
    pub timezone: String,
    pub viewport_width: u32,
    pub viewport_height: u32,
    /// A fresh profile after this many runs ...
    pub recycle_every_runs: u32,
    /// ... or this many failures in a row (`Blocked` recycles at once).
    pub recycle_after_failures: u32,
    /// Recycled profiles are kept this long (10-runbook §6).
    pub archive_keep_days: u32,
    /// How long a run waits for a free profile.
    pub lease_wait_s: f64,
    /// x11vnc on the worker's Xvfb display (live view).
    pub vnc_port: u16,
    /// How the API reaches this worker; default: the container's IP.
    pub live_view_host: Option<String>,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            profiles_dir: PathBuf::from("/profiles"),
            headless: false,
            sandbox: true,
            locale: "en-US".to_owned(),
            timezone: "UTC".to_owned(),
            viewport_width: 1440,
            viewport_height: 900,
            recycle_every_runs: 200,
            recycle_after_failures: 3,
            archive_keep_days: 7,
            lease_wait_s: 30.0,
            vnc_port: 5900,
            live_view_host: None,
        }
    }
}

/// USD per million tokens, for showing cost and for dollar caps (AI-011).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
}

/// How hard the hosted model thinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// LLM providers (ADR-0010, AI-006). A case's `llm_policy` picks between them.
///
/// `model` is the hosted (Anthropic Claude API) model ID; upgrading it is a config change gated by
/// the AI eval (08 §6). Ollama runs on the operator's own hardware and is used for `local_only`
/// cases and for embeddings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub model: String,
    pub anthropic_api_key: Option<Secret>,
    pub effort: Effort,
    pub max_tokens: u32,
    pub timeout_s: f64,
    /// Egress route for the hosted API (06 §2).
    pub route: String,
    /// Server-side fallback model when the requested one declines.
    pub refusal_fallback: bool,

    /// e.g. `http://ollama:11434`; unset = no local model.
    pub ollama_url: Option<String>,
    pub ollama_model: String,
    pub ollama_embed_model: String,
    /// Local model for prompts with images (AI-008); unset = local cases can't send images, and
    /// vision tasks fail with `NotConfigured` under `local_only`.
    pub ollama_vision_model: Option<String>,
    pub ollama_timeout_s: f64,
    /// Context window asked of Ollama, prompt and output together. Ollama's own default is a few
    /// thousand tokens and it silently cuts longer prompts, so it is always sent (ADR-0026).
    pub ollama_num_ctx: u32,

    /// Spend caps (AI-011), used until limits are saved in Settings, which then win whole. Unset =
    /// no cap. They count hosted calls only: per case over its lifetime, and per UTC day over all
    /// cases, in tokens (input + output) or US dollars. Dollar caps need the model's price in
    /// `prices`.
    pub cap_case_tokens: Option<u64>,
    pub cap_day_tokens: Option<u64>,
    pub cap_case_usd: Option<f64>,
    pub cap_day_usd: Option<f64>,
    pub prices: BTreeMap<String, ModelPrice>,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            model: "claude-opus-5-6".to_owned(),
            anthropic_api_key: None,
            effort: Effort::High,
            max_tokens: 16000,
            timeout_s: 300.0,
            route: "direct".to_owned(),
            refusal_fallback: true,
            ollama_url: None,
            ollama_model: "llama3.1:8b".to_owned(),
            ollama_embed_model: "nomic-embed-text".to_owned(),
            ollama_vision_model: None,
            ollama_timeout_s: 600.0,
            ollama_num_ctx: 32768,
            cap_case_tokens: None,
            cap_day_tokens: None,
            cap_case_usd: None,
            cap_day_usd: None,
            prices: BTreeMap::new(),
        }
    }
}

/// Reverse-search fusion (MV-004/005, 04 §5.5): the score is
/// `engine_weight·engines + frame_weight·frames + exact_match_bonus`. Changing a default changes
/// the golden set (08 §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FusionSettings {
    pub engine_weight: f64,
    pub frame_weight: f64,
    pub exact_match_bonus: f64,
    /// Thumbnails this close (Hamming bits) are the same picture.
    pub phash_max_distance: u32,
}

impl Default for FusionSettings {
    fn default() -> Self {
        Self { engine_weight: 2.0, frame_weight: 1.0, exact_match_bonus: 2.0, phash_max_distance: 6 }
    }
}

/// 13 §6: the tools that send nothing about the case to a third party. A trailing `*` matches a
/// prefix.
pub const DEFAULT_AUTO_TOOLS: [&str; 17] = [
    "media_crop",
    "media_ocr",
    "media_metadata",
    "media_keyframes",
    "media_transcribe",
    "media_watch",
    "geo_overpass",
    "geo_overture",
    "geo_nominatim",
    "geo_suncalc",
    "geo_streetlevel",
    "geo_streetview",
    "geo_tiles",
    "geo_terrain",
    "geo_satellite_history",
    "geo_match",
    "geo_weather",
];

/// Geolocation workbench (docs/13). Each new investigation's default budget (13 §4); the operator
/// can change it per investigation. Heimdall ships no skills: the operator's skill pack is mounted
/// into the AI worker at `extra_skills_dir` (ADR-0029), and can change without a release.
///
/// `auto_tools` are the tools the agent runs without asking (13 §6); every other tool on offer is
/// an outside tool and needs the operator's one approval per investigation. Set it as a JSON list,
/// e.g. `HEIMDALL_GEOINT__AUTO_TOOLS='["media_crop", "geo_*"]'`. `agent_adapter` is the `ai`
/// adapter that runs a round, `case_agent_adapter` the one that does for a case investigation (AI-009).
///
/// An investigation that runs as one session (AI-012, ADR-0049) has a budget in money and time in place
/// of the first three: `session_max_usd` and `session_max_minutes`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeointSettings {
    pub max_rounds: u32,
    pub max_tool_calls: u32,
    pub max_input_tokens: u64,
    pub session_max_usd: f64,
    pub session_max_minutes: u32,
    pub extra_skills_dir: Option<PathBuf>,
    pub auto_tools: Vec<String>,
    pub agent_adapter: String,
    pub case_agent_adapter: String,
}

impl Default for GeointSettings {
    fn default() -> Self {
        Self {
            max_rounds: 8,
            max_tool_calls: 30,
            max_input_tokens: 400_000,
            session_max_usd: 5.0,
            session_max_minutes: 60,
            extra_skills_dir: None,
            auto_tools: DEFAULT_AUTO_TOOLS.iter().map(|tool| (*tool).to_owned()).collect(),
            agent_adapter: "ai_geolocate".to_owned(),
            case_agent_adapter: "ai_investigate".to_owned(),
        }
    }
}

/// What the tiles of an imagery source hold. `Image`: pictures for the map. `Terrarium` or `Mapbox`
/// (Terrain-RGB): heights packed into lossless RGB tiles, an elevation source for `geo_terrain`
/// (13 §6.3); the map doesn't offer those as a layer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TileEncoding {
    #[default]
    Image,
    Terrarium,
    Mapbox,
}

/// One XYZ imagery source for the map (13 §8). The worker's tile service fetches its tiles through
/// `route` and caches them; the API serves them from that cache and never calls out itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagerySource {
    /// Template with `{z}`, `{x}`, `{y}`.
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub attribution: String,
    #[serde(default)]
    pub min_zoom: u8,
    #[serde(default = "ImagerySource::default_max_zoom")]
    pub max_zoom: u8,
    #[serde(default = "ImagerySource::default_route")]
    pub route: String,
    /// Requests per second, shared by every worker (NFR-005).
    #[serde(default = "ImagerySource::default_rate")]
    pub rate: f64,
    #[serde(default = "ImagerySource::default_burst")]
    pub burst: u32,
    /// A tile bigger than this is refused (06 §8).
    #[serde(default = "ImagerySource::default_max_bytes")]
    pub max_bytes: u64,
    /// Cached tiles older than this are fetched again.
    #[serde(default = "ImagerySource::default_refresh_days")]
    pub refresh_days: f64,
    #[serde(default)]
    pub encoding: TileEncoding,
    /// Ask for a block of 8 by 8 tiles and three decoy blocks in place of one tile (13 §8.2), 256
    /// requests in all. For a source that allows that many.
    #[serde(default)]
    pub cover: bool,
}

impl ImagerySource {
    const MAX_ZOOM: u8 = 24;

    fn default_max_zoom() -> u8 {
        19
    }

    fn default_route() -> String {
        "vpn".to_owned()
    }

    fn default_rate() -> f64 {
        2.0
    }

    fn default_burst() -> u32 {
        4
    }

    fn default_max_bytes() -> u64 {
        2_000_000
    }

    fn default_refresh_days() -> f64 {
        30.0
    }
}

/// The map (13 §8): a local Protomaps basemap and optional imagery sources.
///
/// `dir` defaults to `<evidence_dir>/map`. It holds `basemap.pmtiles`, `basemap.json` (what was
/// fetched), `assets/` (label fonts and sprites) and `tiles/` (the imagery cache); none of it is
/// evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MapSettings {
    pub dir: Option<PathBuf>,
    /// Egress route for `heimdall map fetch-basemap`.
    pub route: String,
    pub builds_url: String,
    pub build_base_url: String,
    pub assets_url: String,
    pub fontstacks: Vec<String>,
    pub sprites: Vec<String>,
    /// The whole world down to this zoom.
    pub world_zoom: u8,
    /// Inside `--bbox`, down to this zoom.
    pub max_zoom: u8,
    /// An extract that would hold more tiles is refused.
    pub max_tiles: u64,
    pub imagery: BTreeMap<String, ImagerySource>,
    /// How long the API waits for the tile service on a cache miss.
    pub tile_wait_s: f64,
    /// Load the street map and the satellite picture as they are looked at, a large area and its
    /// decoys at a time (13 §8.2). The choice made in Settings goes before this.
    pub stream: bool,
    /// A PMTiles archive of the Protomaps basemap to stream from, such as a copy of your own;
    /// without it the newest build of `builds_url`.
    pub stream_url: Option<String>,
    /// The built-in satellite source; empty for none.
    pub satellite_url: String,
    /// Street areas kept on disk, in GB; the oldest go first.
    pub street_cache_gb: f64,
    /// Street areas older than this are fetched again when they are looked at.
    pub street_refresh_days: f64,
}

impl MapSettings {
    const WORLD_ZOOM_LIMIT: u8 = 10;
    const MAX_ZOOM_LIMIT: u8 = 15;
}

impl Default for MapSettings {
    fn default() -> Self {
        Self {
            dir: None,
            route: "vpn".to_owned(),
            builds_url: "https://build-metadata.protomaps.dev/builds.json".to_owned(),
            build_base_url: "https://build.protomaps.com/".to_owned(),
            assets_url: "https://raw.githubusercontent.com/protomaps/basemaps-assets/main".to_owned(),
            fontstacks: ["Noto Sans Regular", "Noto Sans Medium", "Noto Sans Italic"]
                .map(str::to_owned)
                .to_vec(),
            sprites: ["light", "dark"].map(str::to_owned).to_vec(),
            world_zoom: 6,
            max_zoom: 15,
            max_tiles: 400_000,
            imagery: BTreeMap::new(),
            tile_wait_s: 20.0,
            stream: true,
            stream_url: None,
            satellite_url:
                "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2025_3857/default/g/{z}/{y}/{x}.jpg"
                    .to_owned(),
            street_cache_gb: 5.0,
            street_refresh_days: 180.0,
        }
    }
}

/// Trusted timestamps (EVD-006, 05 §6): the RFC 3161 authority that stamps capture manifests. Off
/// while `url` is unset. New with the Rust backend; the Python reference has no such section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimestampSettings {
    /// Where time-stamp queries are posted, e.g. `https://freetsa.org/tsr`.
    pub url: Option<String>,
    /// The authority's root certificate(s), PEM. Needed with `url`: a token that doesn't lead to one
    /// of them is refused.
    pub ca_file: Option<PathBuf>,
    /// Egress route the authority is reached through.
    pub route: String,
    /// The pause between two queries of a sweep, in seconds.
    pub interval_s: u32,
}

impl Default for TimestampSettings {
    fn default() -> Self {
        Self { url: None, ca_file: None, route: "vpn".to_owned(), interval_s: 15 }
    }
}

/// Sanctions and PEP screening (INV-006): the OpenSanctions collections kept in the database. Nothing
/// is fetched until `heimdall datasets refresh opensanctions` loads them once; the default worker
/// keeps them current after that. New with the Rust backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SanctionsSettings {
    /// OpenSanctions' names of the collections to load.
    pub datasets: Vec<String>,
    /// Where the bulk data is published.
    pub url: String,
    /// Egress route of the download, which says nothing about any case (06 §2).
    pub route: String,
    /// Where a file is kept while it is loaded; default `<evidence_dir>/cache/datasets`,
    /// which backups leave out.
    pub dir: Option<PathBuf>,
}

impl Default for SanctionsSettings {
    fn default() -> Self {
        Self {
            datasets: ["sanctions", "peps"].map(str::to_owned).to_vec(),
            url: "https://data.opensanctions.org".to_owned(),
            route: "direct".to_owned(),
            dir: None,
        }
    }
}

/// The reference shelf (INV-011): public datasets of FollowTheMoney lines kept in the database. Nothing is
/// fetched until `heimdall datasets refresh reference` loads them once; the default worker then looks for
/// a new edition every week.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReferenceSettings {
    pub datasets: Vec<ReferenceDataset>,
    /// Egress route of the download, which says nothing about any case (06 §2).
    pub route: String,
}

impl Default for ReferenceSettings {
    fn default() -> Self {
        let offshore_leaks = ReferenceDataset { name: "icij_offshoreleaks".to_owned(), url: None };
        Self { datasets: vec![offshore_leaks], route: "direct".to_owned() }
    }
}

/// A dataset of the shelf: `"name"` for one OpenSanctions publishes, or `{"name": …, "url": …}` with the
/// address of its index for one from elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "GivenDataset")]
pub struct ReferenceDataset {
    pub name: String,
    pub url: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GivenDataset {
    Name(String),
    Index { name: String, url: String },
}

impl From<GivenDataset> for ReferenceDataset {
    fn from(given: GivenDataset) -> Self {
        match given {
            GivenDataset::Name(name) => Self { name, url: None },
            GivenDataset::Index { name, url } => Self { name, url: Some(url) },
        }
    }
}

/// How serious an alert is, least first (CORE-009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertSeverity {
    #[default]
    Info,
    Warning,
    Critical,
}

impl AlertSeverity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// A service the collector asks where aircraft are (11-data-sources, Flights).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FlightSource {
    #[serde(rename = "adsb.lol")]
    AdsbLol,
    #[serde(rename = "airplanes.live")]
    AirplanesLive,
    #[serde(rename = "adsb.fi")]
    AdsbFi,
}

impl FlightSource {
    /// Its name in settings, stored positions and rate limit keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdsbLol => "adsb.lol",
            Self::AirplanesLive => "airplanes.live",
            Self::AdsbFi => "adsb.fi",
        }
    }
}

/// How a webhook wants its message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebhookFormat {
    /// The text as the body, the severity as ntfy's `Priority`.
    #[default]
    Ntfy,
    /// The Bot API's `sendMessage`: `{chat_id, text}`.
    Telegram,
    /// One JSON object with the alert's fields.
    Json,
}

/// Pushing alerts to a webhook (CORE-009, ADR-0041). Off while `webhook_url` is unset. New with the
/// Rust backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertSettings {
    /// Where alerts are posted. A secret: an ntfy topic or a Telegram bot token in it is all that
    /// is needed to read or send messages.
    pub webhook_url: Option<Secret>,
    pub webhook_format: WebhookFormat,
    /// Sent as `Authorization: Bearer`, e.g. an ntfy access token.
    pub webhook_token: Option<Secret>,
    /// The chat the Telegram bot writes to.
    pub telegram_chat_id: Option<String>,
    /// Egress route the webhook is reached through.
    pub webhook_route: String,
    /// The lowest severity that is pushed.
    pub webhook_min_severity: AlertSeverity,
    /// Puts the alert's title, which can name what is being investigated, in the message. Without it
    /// the message only says that there is an alert and how serious it is.
    pub webhook_details: bool,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            webhook_url: None,
            webhook_format: WebhookFormat::Ntfy,
            webhook_token: None,
            telegram_chat_id: None,
            webhook_route: "vpn".to_owned(),
            webhook_min_severity: AlertSeverity::Info,
            webhook_details: false,
        }
    }
}

/// The collector (02 §6.4, GEO-001, GEO-002, NFR-010): how often it asks for aircraft positions, which
/// sources it asks, where it hears ships, and how long it keeps what they say. New with the Rust backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CollectorSettings {
    /// Egress route the sources are reached through.
    pub route: String,
    /// The pause between two rounds over the areas and watched aircraft, in seconds.
    pub poll_s: u32,
    /// The sources in the order they are tried. An empty list turns flight tracking off.
    pub flight_sources: Vec<FlightSource>,
    /// Sent to adsb.lol when set. It answers without one, for fewer requests a day.
    pub adsblol_api_key: Option<Secret>,
    /// What adsb.lol allows in a day: 500 without a key, 1,000 with a free one, more for feeders.
    pub adsblol_requests_per_day: u32,
    /// airplanes.live answers nobody without one. While it is unset the source is passed over.
    pub airplaneslive_api_key: Option<Secret>,
    /// What the airplanes.live plan allows, by the day. The smallest has 250,000 requests a month.
    pub airplaneslive_requests_per_day: u32,
    /// The `/v1/stream` of an aiscast server: Open Waters, or one of the operator's own. Empty turns
    /// ship tracking off.
    pub ais_url: String,
    /// Sent to it when set. Open Waters answers without one, for a smaller area and fewer ships.
    pub ais_api_key: Option<Secret>,
    /// Every position is kept this long.
    pub retention_days: u32,
    /// One position per aircraft in each interval of this many seconds is kept for good.
    pub sample_s: u32,
}

impl CollectorSettings {
    const MIN_POLL_S: u32 = 5;
    /// Fewer a day than this are not worth asking for: take the source off the list instead.
    const MIN_REQUESTS_PER_DAY: u32 = 10;
    const SAMPLE_S: std::ops::RangeInclusive<u32> = 10..=86_400;
    /// A hundred years: more would run past the dates the database holds.
    const MAX_RETENTION_DAYS: u32 = 36_500;
}

impl Default for CollectorSettings {
    fn default() -> Self {
        Self {
            route: "direct".to_owned(),
            poll_s: 30,
            flight_sources: vec![FlightSource::AdsbLol, FlightSource::AdsbFi, FlightSource::AirplanesLive],
            adsblol_api_key: None,
            adsblol_requests_per_day: 500,
            airplaneslive_api_key: None,
            airplaneslive_requests_per_day: 8000,
            ais_url: "wss://ais.openwaters.io/v1/stream".to_owned(),
            ais_api_key: None,
            retention_days: 90,
            sample_s: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub env: String,
    pub log_level: String,
    pub log_json: bool,

    pub db: DatabaseSettings,
    pub redis_url: Secret,
    /// Encrypts keys entered in Settings ([`crate::vault`], ADR-0028).
    pub secrets_key: Option<Secret>,
    pub evidence_dir: PathBuf,
    /// The built SPA served by the API, if present.
    pub web_dist: Option<PathBuf>,

    pub auth: AuthSettings,
    pub browser: BrowserSettings,
    pub ai: AiSettings,
    pub fusion: FusionSettings,
    pub geoint: GeointSettings,
    pub map: MapSettings,
    pub timestamp: TimestampSettings,
    pub sanctions: SanctionsSettings,
    pub reference: ReferenceSettings,
    pub alerts: AlertSettings,
    pub collector: CollectorSettings,

    /// Set as one JSON object in `HEIMDALL_EGRESS__ROUTES` (06 §2).
    pub egress_routes: BTreeMap<String, EgressRoute>,

    pub upload_max_bytes_video: u64,
    pub upload_max_bytes_other: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            env: "dev".to_owned(),
            log_level: "INFO".to_owned(),
            log_json: true,
            db: DatabaseSettings::default(),
            redis_url: Secret::new("redis://127.0.0.1:6379/0"),
            secrets_key: None,
            evidence_dir: PathBuf::from("/evidence"),
            web_dist: None,
            auth: AuthSettings::default(),
            browser: BrowserSettings::default(),
            ai: AiSettings::default(),
            fusion: FusionSettings::default(),
            geoint: GeointSettings::default(),
            map: MapSettings::default(),
            timestamp: TimestampSettings::default(),
            sanctions: SanctionsSettings::default(),
            reference: ReferenceSettings::default(),
            alerts: AlertSettings::default(),
            collector: CollectorSettings::default(),
            egress_routes: BTreeMap::from([("direct".to_owned(), EgressRoute::default())]),
            upload_max_bytes_video: 4 * 1024 * 1024 * 1024,
            upload_max_bytes_other: 100 * 1024 * 1024,
        }
    }
}

impl Settings {
    /// The settings from this process's environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let vars = std::env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
        Self::from_vars(vars)
    }

    /// The settings from the given variables; names that don't start with `HEIMDALL_` are skipped.
    pub fn from_vars<I, K, V>(vars: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: Into<String>,
    {
        let tree = Value::Object(tree(vars));
        let settings = Settings::deserialize(Lenient(&tree))?;
        settings.validate()?;
        Ok(settings)
    }

    /// Where the map's files live: `map.dir`, or `<evidence_dir>/map`.
    pub fn map_dir(&self) -> PathBuf {
        self.map.dir.clone().unwrap_or_else(|| self.evidence_dir.join("map"))
    }

    /// Where a dataset is kept while it is loaded: `sanctions.dir`, or `<evidence_dir>/cache/datasets`.
    pub fn sanctions_dir(&self) -> PathBuf {
        self.sanctions.dir.clone().unwrap_or_else(|| self.evidence_dir.join("cache").join("datasets"))
    }

    /// The range checks the types don't express.
    fn validate(&self) -> Result<(), ConfigError> {
        let not_negative = "expected a number that is 0 or more";
        for (name, cap) in [("cap_case_usd", self.ai.cap_case_usd), ("cap_day_usd", self.ai.cap_day_usd)] {
            if cap.is_some_and(|cap| cap.is_nan() || cap < 0.0) {
                return Err(ConfigError::at(&["ai", name], not_negative));
            }
        }
        if self.geoint.session_max_usd.is_nan() || self.geoint.session_max_usd < 0.0 {
            return Err(ConfigError::at(&["geoint", "session_max_usd"], not_negative));
        }
        for (model, price) in &self.ai.prices {
            for (name, value) in [("input", price.input), ("output", price.output)] {
                if value.is_nan() || value < 0.0 {
                    return Err(ConfigError::at(&["ai", "prices", model, name], not_negative));
                }
            }
        }
        for (name, zoom, limit) in [
            ("world_zoom", self.map.world_zoom, MapSettings::WORLD_ZOOM_LIMIT),
            ("max_zoom", self.map.max_zoom, MapSettings::MAX_ZOOM_LIMIT),
        ] {
            if zoom > limit {
                return Err(ConfigError::at(&["map", name], format!("expected a zoom from 0 to {limit}")));
            }
        }
        for (name, value) in [
            ("street_cache_gb", self.map.street_cache_gb),
            ("street_refresh_days", self.map.street_refresh_days),
        ] {
            if value.is_nan() || value < 0.0 {
                return Err(ConfigError::at(&["map", name], not_negative));
            }
        }
        let collector = &self.collector;
        if collector.poll_s < CollectorSettings::MIN_POLL_S {
            let message = format!("expected {} seconds or more", CollectorSettings::MIN_POLL_S);
            return Err(ConfigError::at(&["collector", "poll_s"], message));
        }
        for (name, quota) in [
            ("adsblol_requests_per_day", collector.adsblol_requests_per_day),
            ("airplaneslive_requests_per_day", collector.airplaneslive_requests_per_day),
        ] {
            if quota < CollectorSettings::MIN_REQUESTS_PER_DAY {
                let message = format!("expected {} or more", CollectorSettings::MIN_REQUESTS_PER_DAY);
                return Err(ConfigError::at(&["collector", name], message));
            }
        }
        let ais_url = &collector.ais_url;
        if !(ais_url.is_empty() || ais_url.starts_with("wss://") || ais_url.starts_with("ws://")) {
            let message = "expected a wss:// or ws:// address, or nothing".to_owned();
            return Err(ConfigError::at(&["collector", "ais_url"], message));
        }
        if !(1..=CollectorSettings::MAX_RETENTION_DAYS).contains(&collector.retention_days) {
            let message = format!("expected 1 to {} days", CollectorSettings::MAX_RETENTION_DAYS);
            return Err(ConfigError::at(&["collector", "retention_days"], message));
        }
        if !CollectorSettings::SAMPLE_S.contains(&collector.sample_s) {
            let (from, to) = (CollectorSettings::SAMPLE_S.start(), CollectorSettings::SAMPLE_S.end());
            return Err(ConfigError::at(
                &["collector", "sample_s"],
                format!("expected {from} to {to} seconds"),
            ));
        }
        for (key, source) in &self.map.imagery {
            for (name, zoom) in [("min_zoom", source.min_zoom), ("max_zoom", source.max_zoom)] {
                if zoom > ImagerySource::MAX_ZOOM {
                    let message = format!("expected a zoom from 0 to {}", ImagerySource::MAX_ZOOM);
                    return Err(ConfigError::at(&["map", "imagery", key, name], message));
                }
            }
        }
        Ok(())
    }
}

/// The `HEIMDALL_` variables as a tree of strings: `HEIMDALL_DB__POOL_SIZE=20` becomes
/// `{"db": {"pool_size": "20"}}`. A variable for a whole section is put down first, so that
/// `HEIMDALL_AI='{...}'` and `HEIMDALL_AI__EFFORT=low` together give the section with that one
/// field changed.
fn tree<I, K, V>(vars: I) -> Map<String, Value>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: Into<String>,
{
    let mut entries: Vec<(Vec<String>, String, String)> = Vec::new();
    for (name, value) in vars {
        let name = name.as_ref();
        let lower = name.to_lowercase();
        let Some(rest) = lower.strip_prefix(PREFIX) else { continue };
        let mut path: Vec<String> = rest.split(NESTED).map(str::to_owned).collect();
        if path.iter().any(String::is_empty) {
            continue;
        }
        match path.as_slice() {
            // Per-adapter overrides are read by the adapter registry.
            [first, ..] if first == "adapter" => continue,
            // The field is only ever set under its documented name, HEIMDALL_EGRESS__ROUTES.
            [first, ..] if first == "egress_routes" => continue,
            [first, second, ..] if first == "egress" && second == "routes" => {
                path.splice(0..2, ["egress_routes".to_owned()]);
            }
            _ => {}
        }
        entries.push((path, name.to_owned(), value.into()));
    }
    // Shorter paths first; the name settles the order of two spellings of one variable.
    entries.sort_by(|a, b| (a.0.len(), &a.1).cmp(&(b.0.len(), &b.1)));

    let mut root = Map::new();
    'variables: for (path, _name, value) in entries {
        let Some((last, parents)) = path.split_last() else { continue };
        let mut node = &mut root;
        for part in parents {
            let child = node.entry(part.clone()).or_insert_with(|| Value::Object(Map::new()));
            if let Value::String(text) = child {
                // A whole section given as JSON: open it, so that this field lands inside it. Text
                // that isn't a JSON object stays as it is and this field is dropped: a section is
                // then refused when it is read, and a plain value keeps its value, as in Python.
                match serde_json::from_str::<Map<String, Value>>(text) {
                    Ok(opened) => *child = Value::Object(opened),
                    Err(_) => continue 'variables,
                }
            }
            let Value::Object(map) = child else { continue 'variables };
            node = map;
        }
        node.insert(last.clone(), Value::String(value));
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(vars: &[(&str, &str)]) -> Result<Settings, ConfigError> {
        Settings::from_vars(vars.iter().copied())
    }

    #[test]
    fn no_variables_give_the_defaults() {
        let settings = load(&[("PATH", "/bin"), ("OTHER_HEIMDALL_ENV", "x")]).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.map_dir(), PathBuf::from("/evidence/map"));
        assert_eq!(settings.ai.effort, Effort::High);
        assert_eq!(settings.egress_routes.keys().collect::<Vec<_>>(), ["direct"]);
    }

    #[test]
    fn nested_variables_set_fields() {
        let settings = load(&[
            ("HEIMDALL_ENV", "prod"),
            ("HEIMDALL_DB__POOL_SIZE", "20"),
            ("heimdall_ai__effort", "max"),
            ("HEIMDALL_LOG_JSON", "no"),
            ("HEIMDALL_MAP__DIR", "/data/map"),
            ("HEIMDALL_EGRESS__ROUTES", r#"{"direct": {}, "tor": {"proxy": "socks5h://tor:9050"}}"#),
        ])
        .unwrap();
        assert_eq!(settings.env, "prod");
        assert_eq!(settings.db.pool_size, 20);
        assert_eq!(settings.ai.effort, Effort::Max);
        assert!(!settings.log_json);
        assert_eq!(settings.map_dir(), PathBuf::from("/data/map"));
        assert_eq!(settings.egress_routes["tor"].proxy.as_deref(), Some("socks5h://tor:9050"));
    }

    #[test]
    fn evd006_timestamps_are_off_until_an_authority_is_set() {
        assert_eq!(load(&[]).unwrap().timestamp.url, None);
        let settings = load(&[
            ("HEIMDALL_TIMESTAMP__URL", "https://tsa.example/tsr"),
            ("HEIMDALL_TIMESTAMP__CA_FILE", "/run/tsa-root.pem"),
            ("HEIMDALL_TIMESTAMP__INTERVAL_S", "2"),
        ])
        .unwrap();
        assert_eq!(settings.timestamp.url.as_deref(), Some("https://tsa.example/tsr"));
        assert_eq!(settings.timestamp.ca_file, Some(PathBuf::from("/run/tsa-root.pem")));
        assert_eq!((settings.timestamp.route.as_str(), settings.timestamp.interval_s), ("vpn", 2));
    }

    #[test]
    fn inv006_the_sanctions_lists_are_set_by_name() {
        let settings = load(&[("HEIMDALL_EVIDENCE_DIR", "/data")]).unwrap();
        assert_eq!(settings.sanctions, SanctionsSettings::default());
        assert_eq!(settings.sanctions_dir(), PathBuf::from("/data/cache/datasets"));
        let settings = load(&[
            ("HEIMDALL_SANCTIONS__DATASETS", r#"["sanctions"]"#),
            ("HEIMDALL_SANCTIONS__ROUTE", "vpn"),
            ("HEIMDALL_SANCTIONS__DIR", "/scratch"),
        ])
        .unwrap();
        assert_eq!(settings.sanctions.datasets, ["sanctions"]);
        assert_eq!(settings.sanctions.route, "vpn");
        assert_eq!(settings.sanctions_dir(), PathBuf::from("/scratch"));
    }

    #[test]
    fn inv011_a_reference_dataset_is_a_name_or_an_index() {
        assert_eq!(load(&[]).unwrap().reference.datasets[0].name, "icij_offshoreleaks");
        let given =
            r#"["gb_coh_psc", {"name": "local", "url": "https://data.example.org/local/index.json"}]"#;
        let settings = load(&[("HEIMDALL_REFERENCE__DATASETS", given)]).unwrap();
        let datasets: Vec<_> =
            settings.reference.datasets.iter().map(|d| (d.name.as_str(), d.url.as_deref())).collect();
        let index = "https://data.example.org/local/index.json";
        assert_eq!(datasets, [("gb_coh_psc", None), ("local", Some(index))]);
        assert!(load(&[("HEIMDALL_REFERENCE__DATASETS", r#"[{"name": "local"}]"#)]).is_err());
    }

    #[test]
    fn core009_the_webhook_is_off_until_set_and_its_address_never_prints() {
        assert_eq!(load(&[]).unwrap().alerts, AlertSettings::default());
        let settings = load(&[
            ("HEIMDALL_ALERTS__WEBHOOK_URL", "https://api.telegram.org/bot1:hunter2/sendMessage"),
            ("HEIMDALL_ALERTS__WEBHOOK_FORMAT", "telegram"),
            ("HEIMDALL_ALERTS__TELEGRAM_CHAT_ID", "42"),
            ("HEIMDALL_ALERTS__WEBHOOK_DETAILS", "true"),
        ])
        .unwrap();
        assert_eq!(settings.alerts.webhook_format, WebhookFormat::Telegram);
        assert_eq!(settings.alerts.telegram_chat_id.as_deref(), Some("42"));
        assert!(settings.alerts.webhook_details);
        assert!(!format!("{settings:?}").contains("hunter2"));
        let err = load(&[("HEIMDALL_ALERTS__WEBHOOK_FORMAT", "pager")]).unwrap_err();
        assert_eq!(err.variable, "HEIMDALL_ALERTS__WEBHOOK_FORMAT");
    }

    #[test]
    fn geo001_the_collector_settings_are_read_and_checked() {
        let settings = load(&[
            ("HEIMDALL_COLLECTOR__FLIGHT_SOURCES", r#"["adsb.fi", "airplanes.live"]"#),
            ("HEIMDALL_COLLECTOR__RETENTION_DAYS", "30"),
            ("HEIMDALL_COLLECTOR__ADSBLOL_API_KEY", "hunter2"),
        ])
        .unwrap();
        assert_eq!(settings.collector.flight_sources, [FlightSource::AdsbFi, FlightSource::AirplanesLive]);
        assert_eq!((settings.collector.retention_days, settings.collector.poll_s), (30, 30));
        assert!(!format!("{settings:?}").contains("hunter2"));

        for (name, value) in [
            ("HEIMDALL_COLLECTOR__POLL_S", "1"),
            ("HEIMDALL_COLLECTOR__ADSBLOL_REQUESTS_PER_DAY", "0"),
            ("HEIMDALL_COLLECTOR__AIRPLANESLIVE_REQUESTS_PER_DAY", "0"),
            ("HEIMDALL_COLLECTOR__AIS_URL", "https://ais.openwaters.io/v1/stream"),
            ("HEIMDALL_COLLECTOR__RETENTION_DAYS", "0"),
            ("HEIMDALL_COLLECTOR__SAMPLE_S", "0"),
        ] {
            assert_eq!(load(&[(name, value)]).unwrap_err().variable, name);
        }
        let err = load(&[("HEIMDALL_COLLECTOR__FLIGHT_SOURCES", r#"["flightradar"]"#)]).unwrap_err();
        assert!(err.to_string().contains("adsb.lol"), "{err}");
    }

    #[test]
    fn nfr008_an_error_names_the_variable_and_never_the_value() {
        let err = load(&[("HEIMDALL_DB__POOL_SIZE", "hunter2")]).unwrap_err();
        assert_eq!(err.variable, "HEIMDALL_DB__POOL_SIZE");
        assert!(!err.to_string().contains("hunter2"));

        let err = load(&[("HEIMDALL_EGRESS__ROUTES", r#"{"vpn": "hunter2"}"#)]).unwrap_err();
        assert_eq!(err.variable, "HEIMDALL_EGRESS__ROUTES__VPN");
        assert!(!err.to_string().contains("hunter2"));

        let err = load(&[("HEIMDALL_AI__PRICES", r#"{"m": {"input": -1, "output": 1}}"#)]).unwrap_err();
        assert_eq!(err.variable, "HEIMDALL_AI__PRICES__M__INPUT");
    }

    #[test]
    fn nfr008_settings_never_print_their_secrets() {
        let settings = load(&[
            ("HEIMDALL_DB__URL", "postgresql+asyncpg://app:hunter2@db:5432/heimdall"),
            ("HEIMDALL_REDIS_URL", "redis://:hunter2@redis:6379/0"),
            ("HEIMDALL_SECRETS_KEY", "hunter2"),
            ("HEIMDALL_AI__ANTHROPIC_API_KEY", "hunter2"),
        ])
        .unwrap();
        assert!(!format!("{settings:?}").contains("hunter2"));
        assert!(!serde_json::to_string(&settings).unwrap().contains("hunter2"));
        assert_eq!(settings.db.connect_url().expose(), "postgresql://app:hunter2@db:5432/heimdall");
    }

    #[test]
    fn database_urls_work_with_or_without_the_python_driver_name() {
        assert_eq!(driver_url("postgresql+asyncpg://a:b@h/d"), "postgresql://a:b@h/d");
        assert_eq!(driver_url("postgresql://a:b@h/d?x=1+2"), "postgresql://a:b@h/d?x=1+2");
        assert_eq!(driver_url("postgres://h/d"), "postgres://h/d");
        let db = DatabaseSettings {
            migration_url: Some(Secret::new("postgresql+asyncpg://owner@h/d")),
            ..DatabaseSettings::default()
        };
        assert_eq!(db.migration_connect_url().expose(), "postgresql://owner@h/d");
        assert_eq!(
            DatabaseSettings::default().migration_connect_url(),
            DatabaseSettings::default().connect_url()
        );
    }
}
