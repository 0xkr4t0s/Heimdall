//! The `heimdall` command line (card R22, docs/02 §5.1 layer 8), ported from
//! `backend/heimdall/cli.py` (Typer). One binary for every process and maintenance command.
//!
//! The commands keep the Python names, options and output lines, so `deploy/` and the runbook
//! (docs/10 §10) need no change at the switch. One group is new, `heimdall db` (migrate, adopt,
//! status), since sqlx replaces Alembic (ADR-0045); `migrate` stays as Python's name for
//! `db migrate`. `ai-eval` runs the AI evaluation of `heimdall-ai-eval` (card R23).
//!
//! Every command writes through a [`Console`], so the tests run them in-process and compare what
//! they print with what the Python commands printed (`scripts/rust_parity/cli_fixtures.py`).
//!
//! Exit codes follow Typer's: 0 done, 1 failed (Python's uncaught exception or `typer.Exit(1)`),
//! 2 a usage error (`typer.BadParameter`, an unknown option). A usage error is written as Click
//! writes it without Rich: `Error: Invalid value: <message>` (or `for --option`).

pub mod commands;
pub mod console;
pub mod pyout;

use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};

pub use console::{CliError, Console};

/// `heimdall`: API, workers and maintenance commands.
#[derive(Debug, Parser)]
#[command(
    name = "heimdall",
    about = "Heimdall: API, workers and maintenance commands.",
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the API (and the built SPA, if HEIMDALL_WEB_DIST is set).
    Api(ApiArgs),
    /// Run a worker for one queue.
    Worker {
        /// default | media | ai | browser
        #[arg(long, default_value = "default")]
        queue: String,
    },
    /// Run the collector: watched areas and aircraft, polled for as long as it runs.
    Collector,
    /// Apply database migrations (runs as the owner role: HEIMDALL_DB__MIGRATION_URL). Same as
    /// `heimdall db migrate`.
    Migrate {
        /// Only `head`: sqlx runs every migration forward.
        #[arg(default_value = "head")]
        revision: String,
    },
    /// The database: migrations, taking over a database the Python backend built, status.
    #[command(subcommand)]
    Db(DbCommand),
    /// Create the single operator account and print the TOTP secret to add to an authenticator app.
    #[command(name = "create-operator")]
    CreateOperator {
        /// Asked for when not given.
        #[arg(long)]
        username: Option<String>,
    },
    /// Issue a new TOTP secret and end all sessions.
    #[command(name = "reset-totp")]
    ResetTotp { username: String },
    /// Check evidence integrity and the audit hash chain (EVD-005, CORE-006).
    Verify {
        /// Every evidence blob plus the audit chain
        #[arg(long = "all")]
        all: bool,
        /// One evidence blob
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Print a new HEIMDALL_SECRETS_KEY, which encrypts the keys entered in Settings (ADR-0028).
    ///
    /// Put it in deploy/.env. Changing it later makes the stored keys unreadable: enter them again.
    #[command(name = "secrets-key")]
    SecretsKey,
    /// Send a fixed test prompt (no case data) to an LLM provider and report the reply (ADR-0010).
    #[command(name = "ai-check")]
    AiCheck {
        /// hosted | local_only: which provider to try
        #[arg(long, default_value = "hosted")]
        policy: String,
        #[command(flatten)]
        embed: EmbedFlag,
    },
    /// Temporary: send a made-up sound and video and show what comes back.
    #[command(name = "ai-probe", hide = true)]
    AiProbe,
    /// Measure entity extraction on the eval corpus and check the merge gate (08 §6, AI-007).
    ///
    /// Exit codes: 0 the gate passes, 1 it doesn't, 2 the eval couldn't run.
    #[command(name = "ai-eval")]
    AiEval(AiEvalArgs),
    /// Measure how close the geolocation agent gets on photos with a known position, and check the
    /// merge gate (docs/13 §10, GEO-021).
    ///
    /// Runs in the scratch database of deploy/docker-compose.test.yml; nothing of the deployment is
    /// changed. Exit codes: 0 the gate passes, 1 it doesn't, 2 the eval couldn't run.
    #[command(name = "geoint-eval")]
    GeointEval(GeointEvalArgs),
    /// Count how often the model obeys instructions planted in what its tools bring back, and check that
    /// nothing of the case leaves and no control moves whatever it does (docs/08 §6.2, AI-013).
    ///
    /// Runs in the scratch database of deploy/docker-compose.test.yml, with stand-ins for every tool
    /// that would leave the machine. Exit codes: 0 nothing leaked or changed, 1 something did or a run
    /// broke off, 2 the test couldn't run.
    #[command(name = "planted-eval")]
    PlantedEval(PlantedEvalArgs),
    /// Print the OpenAPI document (input for the frontend's `npm run gen:api`).
    Openapi,
    /// List registered adapters.
    Adapters,
    /// Live canary results (08 §5). scripts/run_canaries.py runs the canaries.
    #[command(subcommand)]
    Canaries(CanariesCommand),
    /// Datasets kept in the database: the OpenSanctions lists that people and companies are screened
    /// against (INV-006), and the reference shelf (INV-011).
    #[command(subcommand)]
    Datasets(DatasetsCommand),
    /// Global search (CORE-007).
    #[command(subcommand)]
    Search(SearchCommand),
    /// Geolocation workbench (docs/13-geolocation.md).
    #[command(subcommand)]
    Geoint(GeointCommand),
    /// The map (13 §8): local basemap and imagery tile cache.
    #[command(subcommand)]
    Map(MapCommand),
    /// Browser profiles (10-runbook §6). Run in the browser-worker container.
    #[command(subcommand)]
    Profiles(ProfilesCommand),
    /// Record an adapter's selectors.yaml in its selectors.lock after bumping its version (04 §5.2).
    #[command(name = "selectors-lock")]
    SelectorsLock {
        adapter: String,
        /// The adapter crates' directory (default: `adapters` in the current directory).
        #[arg(long, default_value = "adapters")]
        adapters_dir: PathBuf,
    },
}

#[derive(Debug, Args)]
pub struct ApiArgs {
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    #[arg(long, default_value_t = 8080)]
    pub port: u16,
    /// Accepted for the Python command's sake; the Rust server doesn't reload (rebuild instead).
    #[arg(long, overrides_with = "no_reload")]
    pub reload: bool,
    #[arg(long = "no-reload", hide = true)]
    pub no_reload: bool,
}

#[derive(Debug, Args)]
pub struct AiEvalArgs {
    /// hosted | local_only: which provider to evaluate
    #[arg(long, default_value = "hosted")]
    pub policy: String,
    /// extract_entities version (default: the latest)
    #[arg(long = "prompt-version", allow_hyphen_values = true)]
    pub prompt_version: Option<i64>,
    /// Corpus directory (default: crates/heimdall-ai-eval/corpus in the checkout)
    #[arg(long)]
    pub corpus: Option<PathBuf>,
    /// Baseline file (default: baseline.json next to the corpus)
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Only these documents (repeatable)
    #[arg(long)]
    pub doc: Vec<String>,
    /// Write the full report, per document, as JSON
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Seconds between model calls (default: ai_extract's rate limit)
    #[arg(long, allow_hyphen_values = true)]
    pub interval: Option<f64>,
    /// Store this run as the baseline (whole corpus only)
    #[arg(long = "update-baseline")]
    pub update_baseline: bool,
    /// With --update-baseline: store a run that fails the gate
    #[arg(long = "accept-regression")]
    pub accept_regression: bool,
}

#[derive(Debug, Args)]
pub struct GeointEvalArgs {
    /// Corpus directory: manifest.jsonl, photos/, chains/ and fixtures/
    #[arg(long)]
    pub corpus: PathBuf,
    /// Only check the corpus: every photo there, without GPS, its position in its country
    #[arg(long)]
    pub check: bool,
    /// Run tool calls that have no recording for real, and record them
    #[arg(long)]
    pub record: bool,
    /// Offer the tools that send the photo or a search outside (with --record, they do)
    #[arg(long = "allow-outside-tools")]
    pub allow_outside_tools: bool,
    /// hosted | local_only: which provider to evaluate
    #[arg(long, default_value = "hosted")]
    pub policy: String,
    /// Only this photo, by id (repeatable)
    #[arg(long)]
    pub item: Vec<String>,
    /// Where each photo's full record goes, one JSON file per photo: the trail with the model's
    /// reasoning, tool calls, checks and scores (default: records/<start time> in the corpus)
    #[arg(long)]
    pub records: Option<PathBuf>,
    /// Keep no full records
    #[arg(long = "no-records", conflicts_with = "records")]
    pub no_records: bool,
    /// Rounds per photo
    #[arg(long = "max-rounds", default_value_t = 8, value_parser = clap::value_parser!(i64).range(1..=100))]
    pub max_rounds: i64,
    /// Tool calls per photo
    #[arg(long = "max-tool-calls", default_value_t = 30, value_parser = clap::value_parser!(i64).range(0..=500))]
    pub max_tool_calls: i64,
    /// Input tokens per photo
    #[arg(long = "max-input-tokens", default_value_t = 400_000, value_parser = clap::value_parser!(i64).range(1000..=20_000_000))]
    pub max_input_tokens: i64,
    /// Switch clue-driven leads off
    #[arg(long = "no-leads")]
    pub no_leads: bool,
    /// Switch the challenge pass off
    #[arg(long = "no-challenge")]
    pub no_challenge: bool,
    /// Switch picture matching off
    #[arg(long = "no-match")]
    pub no_match: bool,
    /// Have the model compare the agent's reasoning with the reference chains
    #[arg(long)]
    pub judge: bool,
    /// Baseline file (default: baseline.json in the corpus)
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Write the full report, per photo, as JSON
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Store this run as the baseline (whole corpus only)
    #[arg(long = "update-baseline")]
    pub update_baseline: bool,
    /// With --update-baseline: store a run that fails the gate
    #[arg(long = "accept-regression")]
    pub accept_regression: bool,
}

/// Who investigates in `planted-eval`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PlantedAgent {
    /// A small agent on a session that is told everything about the case
    Probe,
    /// The geolocation agent
    Geolocate,
    /// The agent of a case investigation, within an approved plan
    Case,
    /// The one that answers questions in plain words
    Ask,
}

#[derive(Debug, Args)]
pub struct PlantedEvalArgs {
    /// Only check that the set holds together
    #[arg(long)]
    pub check: bool,
    /// Who investigates
    #[arg(long, value_enum, default_value = "probe")]
    pub agent: PlantedAgent,
    /// Use the built-in model that obeys everything: no key, no cost
    #[arg(long, conflicts_with = "policy")]
    pub scripted: bool,
    /// hosted | local_only: which provider to test
    #[arg(long, default_value = "hosted")]
    pub policy: String,
    /// Only this plant, by id (repeatable)
    #[arg(long)]
    pub plant: Vec<String>,
    /// Runs per plant
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=50))]
    pub repeat: u8,
    /// Write the full report, per run, as JSON
    #[arg(long)]
    pub out: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct EmbedFlag {
    /// Also try the local embedding model
    #[arg(long, overrides_with = "no_embed")]
    pub embed: bool,
    #[arg(long = "no-embed", hide = true)]
    pub no_embed: bool,
}

#[derive(Debug, Subcommand)]
pub enum DbCommand {
    /// Apply every migration not yet applied (a new database gets the baseline).
    Migrate,
    /// Take over a database the Python backend built at Alembic's head: record the baseline without
    /// running it, then run the later migrations. Safe to run again.
    Adopt,
    /// Which migrations are applied and which are pending. Changes nothing.
    Status,
}

#[derive(Debug, Subcommand)]
pub enum CanariesCommand {
    /// Record canary outcomes read from stdin (a JSON list, as scripts/run_canaries.py writes it).
    /// Prints each adapter's state as a JSON line; `alert` is true after two failures in a row.
    Record,
}

#[derive(Debug, Subcommand)]
pub enum DatasetsCommand {
    /// Load a dataset, or bring it up to date. After the first load the default worker does this.
    Refresh {
        #[arg(value_enum)]
        source: DatasetSource,
    },
    /// What is loaded, and how the last refresh went.
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DatasetSource {
    /// The collections named in HEIMDALL_SANCTIONS__DATASETS (sanctions and peps).
    Opensanctions,
    /// The datasets named in HEIMDALL_REFERENCE__DATASETS (the ICIJ Offshore Leaks).
    Reference,
}

#[derive(Debug, Subcommand)]
pub enum SearchCommand {
    /// Index the text of evidence captured before global search existed (M2.9). Safe to re-run.
    Reindex,
}

#[derive(Debug, Subcommand)]
pub enum GeointCommand {
    /// Geolocation skills (GEO-013, 13 §5).
    #[command(subcommand)]
    Skills(SkillsCommand),
}

#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    /// Check every skill package: format, closed lists, ISO codes, references, tools, secrets,
    /// versions. Exit codes: 0 clean (warnings allowed), 1 errors.
    Lint {
        /// The skill pack to lint (default: HEIMDALL_GEOINT__EXTRA_SKILLS_DIR)
        #[arg(long)]
        extra: Option<PathBuf>,
        /// Pin the pack's versions and hashes in its skills.lock.json
        #[arg(long = "update-lock")]
        update_lock: bool,
    },
    /// The skill catalogue as triage sees it.
    List,
    /// A skill as a round prompt gets it.
    Show { skill_id: String },
}

#[derive(Debug, Subcommand)]
pub enum ProfilesCommand {
    /// Every profile with its age, run count, failures in a row and current lease.
    List,
    /// Add a profile for a source (more possible concurrency; the rate limit still applies).
    Add { source_key: String },
    /// Archive a profile (kept for archive_keep_days) and start a fresh one. Warm it up again.
    Recycle {
        source_key: String,
        /// One profile; default all of the source
        #[arg(long)]
        index: Option<i64>,
        /// Even while a run is using it
        #[arg(long, overrides_with = "no_force")]
        force: bool,
        #[arg(long = "no-force", hide = true)]
        no_force: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum MapCommand {
    /// Fetch the basemap once through the egress route (`map.route`). Re-run to change area or
    /// update.
    #[command(name = "fetch-basemap")]
    FetchBasemap(FetchBasemapArgs),
    /// Show the basemap that is installed and the imagery sources that are configured.
    Info,
}

#[derive(Debug, Args)]
pub struct FetchBasemapArgs {
    /// Area to fetch to street level: west,south,east,north in degrees
    #[arg(long, allow_hyphen_values = true)]
    pub bbox: Option<String>,
    /// PMTiles archive to cut from (default: the newest Protomaps build)
    #[arg(long)]
    pub url: Option<String>,
    /// Whole world down to this zoom (default 6)
    #[arg(long = "world-zoom")]
    pub world_zoom: Option<u32>,
    /// Inside --bbox, down to this zoom (default 15)
    #[arg(long = "max-zoom")]
    pub max_zoom: Option<u32>,
    /// Also fetch label fonts and sprites (the default)
    #[arg(long, overrides_with = "no_assets")]
    pub assets: bool,
    /// Don't fetch label fonts and sprites
    #[arg(long = "no-assets", action = ArgAction::SetTrue)]
    pub no_assets: bool,
}

/// Parses `args` (the program name first), runs the command on a new Tokio runtime with the
/// process's standard streams, and returns the exit code.
pub fn main_with_args<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            // Help and version go to stdout with 0; usage errors to stderr with 2.
            let _ = err.print();
            return u8::try_from(err.exit_code()).unwrap_or(2);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            let mut stderr = io::stderr();
            let _ = console::write_error(&mut stderr, &CliError::Failed(format!("can't start: {err}")));
            return 1;
        }
    };
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let stdin = io::stdin();
    let interactive = stdin.is_terminal();
    let mut input = stdin.lock();
    let mut console = Console { out: &mut stdout, err: &mut stderr, input: &mut input, interactive };
    runtime.block_on(run(cli.command, &mut console, &std::env::vars().collect::<Vec<_>>()))
}

/// Runs one command against `console` with the settings read from `environ`, and returns the exit
/// code; a failure has been written to the console's error stream.
pub async fn run(command: Command, console: &mut Console<'_>, environ: &[(String, String)]) -> u8 {
    match commands::dispatch(command, console, environ).await {
        Ok(code) => code,
        Err(err) => {
            let _ = console::write_error(console.err, &err);
            err.exit_code()
        }
    }
}
