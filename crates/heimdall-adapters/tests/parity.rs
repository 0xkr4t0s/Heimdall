//! The catalogue against the Python reference's `Registry.discover()`: fixtures from
//! `scripts/rust_parity/adapters_fixtures.py` (docs/08 §8 rule 2).
//!
//! Every adapter in the catalogue must be one the reference discovers, or be named in
//! `WITHOUT_REFERENCE` (written in Rust, never in Python). A ported one has the reference's name,
//! version and kind, and the registry must give it the config, hash and missing requirements Python
//! gives it.
//! Adapters still to port are in the fixture and not in the catalogue; each adapter card adds its
//! line and these tests then cover it.
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use heimdall_adapter_sdk::case_kit::CaseInput;
use heimdall_adapter_sdk::{
    Adapter, AdapterError, AdapterMeta, DynAdapter, Registry, RunContext, RunSummary,
};
use heimdall_adapters::{ADAPTER_NAMES, WITHOUT_REFERENCE, reference_registry};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The port card of each adapter the reference has (docs/09 section R, adapter crates).
const CARDS: [(&str, &str); 27] = [
    ("demo_echo", "A1"),
    ("ti_dns", "A2"),
    ("ti_rdap", "A3"),
    ("ti_crtsh", "A4"),
    ("media_crop", "A5"),
    ("media_thumbs", "A6"),
    ("media_metadata", "A7"),
    ("media_ocr", "A8"),
    ("media_keyframes", "A9"),
    ("media_ingest", "A10"),
    ("media_transcribe", "A11"),
    ("geo_tiles", "A12"),
    ("geo_overpass", "A13"),
    ("geo_nominatim", "A14"),
    ("geo_suncalc", "A15"),
    ("geo_terrain", "A16"),
    ("inv_username", "A17"),
    ("demo_geolocate", "A18"),
    ("ai_extract", "A19"),
    ("ai_summary", "A20"),
    ("ai_suggest", "A21"),
    ("browser_warmup", "A22"),
    ("capture_page", "A23"),
    ("revimg_yandex", "A24"),
    ("revimg_google_lens", "A25"),
    ("geo_streetview", "A26"),
    ("web_search", "A27"),
];

fn fixture() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/catalogue.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn reference_adapters(fixture: &Value) -> BTreeMap<String, Value> {
    fixture["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["name"].as_str().unwrap().to_owned(), a.clone()))
        .collect()
}

#[test]
fn core012_every_reference_adapter_has_a_port_card_and_a_crate_name() {
    let fixture = fixture();
    let reference: BTreeSet<String> = reference_adapters(&fixture).into_keys().collect();
    let cards: BTreeSet<String> = CARDS.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(reference, cards);
    for adapter in fixture["adapters"].as_array().unwrap() {
        let name = adapter["name"].as_str().unwrap();
        // The reference found it in its own package, so its crate is named after it alone.
        assert_eq!(adapter["package"], json!(format!("heimdall.adapters.{name}")));
        assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'), "{name}");
    }
}

#[test]
fn core012_the_catalogue_holds_only_reference_adapters_with_their_manifest() {
    let fixture = fixture();
    let reference = reference_adapters(&fixture);
    for name in WITHOUT_REFERENCE {
        assert!(ADAPTER_NAMES.contains(name), "{name} is not in the catalogue");
        assert!(!reference.contains_key(*name), "{name} is an adapter of the reference");
    }
    for registered in reference_registry(&[]).unwrap().iter() {
        let meta = registered.adapter.meta();
        let Some(expected) = reference.get(&meta.name) else {
            panic!("{} is not an adapter of the reference", meta.name);
        };
        assert_eq!(json!(meta.version), expected["version"], "{}", meta.name);
        assert_eq!(json!(meta.kind.as_str()), expected["kind"], "{}", meta.name);
        assert_eq!(json!(meta.requires), expected["requires"], "{}", meta.name);
    }
    let still_to_port: Vec<String> = CARDS
        .iter()
        .filter(|(name, _)| !ADAPTER_NAMES.contains(name))
        .map(|(name, card)| format!("{name} ({card})"))
        .collect();
    eprintln!("adapters still to port: {}", still_to_port.join(", "));
}

fn environ(environment: &Value) -> Vec<(String, String)> {
    environment["environ"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

fn check(registry: &Registry, environment: &Value) {
    let label = environment["label"].as_str().unwrap();
    for registered in registry.iter() {
        let expected = &environment["adapters"][registered.name()];
        assert!(expected.is_object(), "{label}: {} missing from the fixture", registered.name());
        assert_eq!(Value::Object(registered.config.clone()), expected["config"], "{label}");
        assert_eq!(json!(registered.config_hash), expected["config_hash"], "{label}");
        assert_eq!(json!(registered.missing_requirements), expected["missing_requirements"], "{label}");
    }
    // `discover()` iterates by name; so does the registry.
    let order: Vec<&str> = registry.iter().map(|r| r.name()).collect();
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(order, sorted, "{label}");
}

/// An adapter that is only its manifest: the registry looks at nothing else.
struct ManifestOnly(AdapterMeta);

#[async_trait]
impl Adapter for ManifestOnly {
    type Input = CaseInput;

    fn meta(&self) -> &AdapterMeta {
        &self.0
    }

    async fn run(&self, _ctx: &dyn RunContext, _input: CaseInput) -> Result<RunSummary, AdapterError> {
        Ok(RunSummary::default())
    }
}

/// Every adapter the reference discovers, ported or not, read from its own `adapter.toml`, gets the
/// config, hash and missing requirements Python gave it.
#[test]
fn core012_nfr012_every_reference_manifest_registers_as_discover_registers_it() {
    let fixture = fixture();
    let manifests: Vec<Arc<dyn DynAdapter>> = fixture["adapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            let meta = AdapterMeta::from_toml(a["manifest"].as_str().unwrap()).unwrap();
            assert_eq!(json!(meta.name), a["name"]);
            Arc::new(ManifestOnly(meta)) as Arc<dyn DynAdapter>
        })
        .collect();
    for environment in fixture["environments"].as_array().unwrap() {
        let registry = Registry::new(manifests.clone(), &environ(environment)).unwrap();
        assert_eq!(registry.len(), manifests.len());
        check(&registry, environment);
    }
}

/// The compiled-in adapters, with their own manifests, give the same.
#[test]
fn core012_nfr012_the_registry_reads_config_as_discover_does() {
    let fixture = fixture();
    for environment in fixture["environments"].as_array().unwrap() {
        check(&reference_registry(&environ(environment)).unwrap(), environment);
    }
}
