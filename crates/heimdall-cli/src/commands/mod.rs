//! One module per group of commands. Each command returns its exit code or a [`CliError`].

pub mod account;
pub mod ai;
pub mod catalogue;
pub mod datasets;
pub mod db;
pub mod eval;
pub mod evidence;
pub mod geoint;
pub mod geoint_eval;
pub mod map;
pub mod planted_eval;
pub mod process;
pub mod profiles;

use heimdall_core::config::Settings;
use heimdall_store::Database;

use crate::{
    CanariesCommand, CliError, Command, Console, DatasetSource, DatasetsCommand, DbCommand, GeointCommand,
    MapCommand, ProfilesCommand, SearchCommand, SkillsCommand,
};

/// `get_settings()`: the settings from `environ`. A variable that doesn't read is a failure that
/// names it, never its value (NFR-008).
pub fn settings(environ: &[(String, String)]) -> Result<Settings, CliError> {
    Settings::from_vars(environ.iter().cloned()).map_err(CliError::failed)
}

/// The runtime role's pool (`Database(settings.db.url)`).
pub fn runtime_db(settings: &Settings) -> Result<Database, CliError> {
    Database::runtime(&settings.db).map_err(|e| CliError::failed(format!("database: {e}")))
}

pub async fn dispatch(
    command: Command,
    console: &mut Console<'_>,
    environ: &[(String, String)],
) -> Result<u8, CliError> {
    match command {
        Command::Api(args) => process::api(args, console, settings(environ)?).await,
        Command::Worker { queue } => process::worker(&queue, settings(environ)?).await,
        Command::Collector => process::collector(settings(environ)?).await,
        Command::Migrate { revision } => db::migrate(&revision, console, &settings(environ)?).await,
        Command::Db(DbCommand::Migrate) => db::migrate("head", console, &settings(environ)?).await,
        Command::Db(DbCommand::Adopt) => db::adopt(console, &settings(environ)?).await,
        Command::Db(DbCommand::Status) => db::status(console, &settings(environ)?).await,
        Command::CreateOperator { username } => account::create_operator(username, console, environ).await,
        Command::ResetTotp { username } => account::reset_totp(&username, console, &settings(environ)?).await,
        Command::Verify { all, sha256 } => evidence::verify(all, sha256.as_deref(), console, environ).await,
        Command::SecretsKey => catalogue::secrets_key(console),
        Command::AiCheck { policy, embed } => {
            ai::ai_check(&policy, embed.embed, console, &settings(environ)?, environ).await
        }
        Command::AiProbe => ai::ai_probe(console, &settings(environ)?, environ).await,
        Command::AiEval(args) => eval::ai_eval(args, console, environ).await,
        Command::GeointEval(args) => geoint_eval::geoint_eval(args, console, environ).await,
        Command::PlantedEval(args) => planted_eval::planted_eval(args, console, environ).await,
        Command::Openapi => catalogue::openapi(console),
        Command::Adapters => catalogue::adapters(console, environ),
        Command::Canaries(CanariesCommand::Record) => catalogue::canaries_record(console, environ).await,
        Command::Datasets(DatasetsCommand::Refresh { source: DatasetSource::Opensanctions }) => {
            datasets::refresh(console, &settings(environ)?).await
        }
        Command::Datasets(DatasetsCommand::Refresh { source: DatasetSource::Reference }) => {
            datasets::refresh_reference(console, &settings(environ)?).await
        }
        Command::Datasets(DatasetsCommand::Status) => datasets::status(console, &settings(environ)?).await,
        Command::Search(SearchCommand::Reindex) => {
            evidence::search_reindex(console, &settings(environ)?).await
        }
        Command::Geoint(GeointCommand::Skills(SkillsCommand::Lint { extra, update_lock })) => {
            geoint::skills_lint(extra, update_lock, console, &settings(environ)?)
        }
        Command::Geoint(GeointCommand::Skills(SkillsCommand::List)) => {
            geoint::skills_list(console, &settings(environ)?)
        }
        Command::Geoint(GeointCommand::Skills(SkillsCommand::Show { skill_id })) => {
            geoint::skills_show(&skill_id, console, &settings(environ)?)
        }
        Command::Map(MapCommand::FetchBasemap(args)) => map::fetch_basemap(args, console, environ).await,
        Command::Map(MapCommand::Info) => map::info(console, &settings(environ)?),
        Command::Profiles(ProfilesCommand::List) => profiles::list(console, &settings(environ)?).await,
        Command::Profiles(ProfilesCommand::Add { source_key }) => {
            profiles::add(&source_key, console, &settings(environ)?)
        }
        Command::Profiles(ProfilesCommand::Recycle { source_key, index, force, .. }) => {
            profiles::recycle(&source_key, index, force, console, &settings(environ)?).await
        }
        Command::SelectorsLock { adapter, adapters_dir } => {
            catalogue::selectors_lock(&adapter, &adapters_dir, console)
        }
    }
}
