//! Layer 0 of the Heimdall backend (docs/02 §5, ADR-0043): what every other crate shares and nothing
//! that touches the network, the database or a process.
//!
//! - [`config`]: settings from `HEIMDALL_` environment variables, nested with `__` (02 §7).
//! - [`errors`]: the typed adapter errors and their retry policy (04 §3).
//! - [`ids`], [`timeutil`]: ULIDs and UTC time.
//! - [`canonical`]: canonical JSON and SHA-256 for hashing (audit chain, config hashes).
//! - [`logging`]: JSON logs with secret redaction (NFR-006, NFR-008).
//! - [`plates`]: number plates and the services that look them up (INV-012).
//! - [`secret`]: a string that never prints.
//! - [`sound`]: recordings for models that hear (AI-018).
//! - [`vault`]: keys the operator enters in Settings, sealed at rest (ADR-0028).
//! - [`evidence`]: the evidence reference types adapters and the API pass around (05).

pub mod canonical;
pub mod config;
pub mod errors;
pub mod evidence;
pub mod ids;
pub mod logging;
pub mod plates;
pub mod secret;
pub mod sound;
pub mod timeutil;
pub mod vault;

mod lenient;

pub use config::{ConfigError, Settings};
pub use errors::{AdapterError, ErrorClass};
pub use ids::new_id;
pub use secret::{REDACTED, Secret};
