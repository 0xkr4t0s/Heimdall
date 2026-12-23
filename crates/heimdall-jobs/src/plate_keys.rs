//! The keys of the number plate services that the operator entered in Settings (INV-012, ADR-0073), put
//! into the config of an `inv_plate` run. They are read for each run, so a key entered now holds for the
//! next lookup without a restart.

use heimdall_adapter_sdk::RegisteredAdapter;
use heimdall_ai::keys::{self, KeyError};
use heimdall_core::plates::SERVICES;
use heimdall_core::secret::Secret;
use heimdall_store::Database;
use serde_json::{Map, Value};

pub const ADAPTER: &str = "inv_plate";
/// Where the config lists the services whose stored key can't be read.
/// `heimdall_adapter_inv_plate::UNREADABLE_KEYS`; a test in heimdall-api holds the two together.
pub const UNREADABLE_KEYS: &str = "unreadable_keys";

/// The adapter's config for a run. A stored key wins over the environment's. One that can't be
/// decrypted takes the environment's away too, and its service is listed, so that a run says so
/// instead of quietly using another account.
pub async fn run_config(
    db: &Database,
    master: Option<&Secret>,
    reg: &RegisteredAdapter,
) -> Result<Map<String, Value>, sqlx::Error> {
    let mut config = reg.config.clone();
    if reg.name() != ADAPTER {
        return Ok(config);
    }
    let mut unreadable = Vec::new();
    let mut conn = db.acquire().await?;
    for service in &SERVICES {
        let Some(field) = service.key else { continue };
        match keys::get(&mut conn, master, &service.secret_name()).await {
            Ok(None) => {}
            Ok(Some(key)) => {
                config.insert(field.to_owned(), Value::String(key.expose().to_owned()));
            }
            Err(KeyError::Vault(_)) => {
                config.remove(field);
                unreadable.push(Value::String(service.id.to_owned()));
            }
            Err(KeyError::Database(e)) => return Err(e),
        }
    }
    if !unreadable.is_empty() {
        config.insert(UNREADABLE_KEYS.to_owned(), Value::Array(unreadable));
    }
    Ok(config)
}
