//! The adapter registry (CORE-012): port of `adapters/registry.py`.
//!
//! The reference discovers adapters by importing every sub-package of `heimdall.adapters`; in Rust
//! the list of compiled-in adapters is the catalogue crate's `registry()` (`heimdall-adapters`,
//! card R27), which hands it to [`Registry::new`]. What the registry adds is the same: each
//! adapter's effective config, the hash recorded with every run (NFR-012) and the environment
//! variables it still needs.
//!
//! Config precedence for one adapter: `adapter.toml` `[config]` defaults, then
//! `HEIMDALL_ADAPTER__<NAME>__<KEY>` environment variables (02 §7). An adapter with `config_from`
//! takes that adapter's variables before its own.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use heimdall_core::canonical::{canonical_json, sha256_hex};
use serde_json::{Map, Value};

use crate::adapter::DynAdapter;

/// Key fragments whose values are hashed by presence only.
const SECRET_HINTS: [&str; 4] = ["key", "secret", "token", "password"];

/// An adapter with its effective config.
#[derive(Clone)]
pub struct RegisteredAdapter {
    pub adapter: Arc<dyn DynAdapter>,
    pub config: Map<String, Value>,
    pub config_hash: String,
    /// Variables of `requires` that are unset or empty: the adapter stays off until they are set.
    pub missing_requirements: Vec<String>,
}

impl fmt::Debug for RegisteredAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredAdapter")
            .field("name", &self.name())
            .field("config_hash", &self.config_hash)
            .field("missing_requirements", &self.missing_requirements)
            .finish_non_exhaustive()
    }
}

impl RegisteredAdapter {
    pub fn name(&self) -> &str {
        &self.adapter.meta().name
    }
}

/// Two adapters share a name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("duplicate adapter name {0}")]
pub struct DuplicateAdapter(pub String);

/// `adapter_config`: the defaults, then every `HEIMDALL_ADAPTER__<NAME>__<KEY>` variable in the
/// order given (a later one wins), its key lower-cased and its value kept as text.
pub fn adapter_config(
    name: &str,
    defaults: &Map<String, Value>,
    environ: &[(String, String)],
) -> Map<String, Value> {
    let mut config = defaults.clone();
    let prefix = format!("HEIMDALL_ADAPTER__{}__", name.to_uppercase());
    for (key, value) in environ {
        if let Some(rest) = key.strip_prefix(&prefix) {
            config.insert(rest.to_lowercase(), Value::String(value.clone()));
        }
    }
    config
}

/// `config_hash`: SHA-256 of the canonical JSON of the effective config (NFR-012). A value whose
/// key contains `key`, `secret`, `token` or `password` is hashed as `<set>`, so the hash says a
/// secret is there without depending on it.
pub fn config_hash(config: &Map<String, Value>) -> String {
    let safe: Map<String, Value> = config
        .iter()
        .map(|(k, v)| {
            let hidden = SECRET_HINTS.iter().any(|hint| k.contains(hint));
            (k.clone(), if hidden { Value::String("<set>".to_owned()) } else { v.clone() })
        })
        .collect();
    sha256_hex(canonical_json(&Value::Object(safe)))
}

/// The adapters of one process, by name.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    items: BTreeMap<String, RegisteredAdapter>,
}

impl Registry {
    /// `Registry(adapters, environ)`. `environ` is the process environment as name–value pairs
    /// (`std::env::vars().collect()`), or a test's own.
    pub fn new(
        adapters: Vec<Arc<dyn DynAdapter>>,
        environ: &[(String, String)],
    ) -> Result<Self, DuplicateAdapter> {
        let lookup: BTreeMap<&str, &str> = environ.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let mut items = BTreeMap::new();
        for adapter in adapters {
            let meta = adapter.meta();
            if items.contains_key(&meta.name) {
                return Err(DuplicateAdapter(meta.name.clone()));
            }
            let shared = meta.config_from.as_ref().map(|from| adapter_config(from, &meta.config, environ));
            let config = adapter_config(&meta.name, shared.as_ref().unwrap_or(&meta.config), environ);
            let missing = meta
                .requires
                .iter()
                .filter(|r| lookup.get(r.as_str()).is_none_or(|v| v.is_empty()))
                .cloned()
                .collect();
            let hash = config_hash(&config);
            let name = meta.name.clone();
            items.insert(
                name,
                RegisteredAdapter { adapter, config, config_hash: hash, missing_requirements: missing },
            );
        }
        Ok(Self { items })
    }

    /// The registry over this process's environment.
    pub fn from_env(adapters: Vec<Arc<dyn DynAdapter>>) -> Result<Self, DuplicateAdapter> {
        let environ: Vec<(String, String)> = std::env::vars().collect();
        Self::new(adapters, &environ)
    }

    pub fn get(&self, name: &str) -> Option<&RegisteredAdapter> {
        self.items.get(name)
    }

    /// Every adapter, by name.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredAdapter> {
        self.items.values()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
