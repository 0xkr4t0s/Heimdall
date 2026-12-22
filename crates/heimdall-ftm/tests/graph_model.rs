//! ADR-0005: the Hd* extension schemata load into the FtM model (08 §3 Graph). Port of
//! `backend/tests/unit/test_graph_model.py`; the test names are the Python ones. The checks on
//! FollowTheMoney's own singleton and statement entities stay with the Python library.

#![allow(clippy::unwrap_used)]

use heimdall_ftm::identity::STRONG_IDS;
use heimdall_ftm::model::{EXTENSION_YAML, Model, model};
use heimdall_ftm::props::caption;

// 03 §2.2: every schema in the table (plus HdAirplane) is in the YAML, and nothing else is.
const DOCUMENTED: [(&str, &str); 17] = [
    ("HdDomain", "Thing"),
    ("HdIpAddress", "Thing"),
    ("HdCertificate", "Thing"),
    ("HdDnsRecord", "Interest"),
    ("HdBreach", "Thing"),
    ("HdWebResult", "Thing"),
    ("HdMediaFrame", "Image"),
    ("HdOnionService", "Thing"),
    ("HdAreaOfInterest", "Thing"),
    ("HdConflictEvent", "Event"),
    ("HdGeolocation", "Thing"),
    ("HdAirplane", "Airplane"),
    ("HdResolvesTo", "Interest"),
    ("HdUsesCertificate", "Interest"),
    ("HdSameAvatar", "Interest"),
    ("HdAppearsIn", "Interest"),
    ("HdProfileLink", "Interest"),
];
// 03 §2.1: the FtM core schemata Heimdall relies on, checked against the vendored schema files.
const FTM_CORE: [&str; 27] = [
    "Person",
    "Organization",
    "Company",
    "PublicBody",
    "LegalEntity",
    "UserAccount",
    "HyperText",
    "Document",
    "Image",
    "Video",
    "Audio",
    "Vessel",
    "Airplane",
    "Vehicle",
    "Address",
    "Event",
    "Ownership",
    "Directorship",
    "Membership",
    "Employment",
    "Family",
    "Associate",
    "UnknownLink",
    "Identification",
    "Sanction",
    "Note",
    "Mention",
];

#[test]
fn graph_extension_schemata_load() {
    let mut documented: Vec<&str> = DOCUMENTED.iter().map(|(name, _)| *name).collect();
    documented.sort_unstable();
    assert_eq!(model().extension_schemata(), documented);
    for (name, parent) in DOCUMENTED {
        assert!(model().get(name).unwrap().is_a(parent), "{name}");
    }
    for name in FTM_CORE {
        assert!(model().get(name).is_some(), "{name}");
    }
}

#[test]
fn graph_statement_entity_round_trip() {
    // What is left of the Python test without FollowTheMoney's statement entity: the caption.
    assert_eq!(caption("HdIpAddress", &[("ipAddress", "192.0.2.1")]).unwrap(), "192.0.2.1");
}

#[test]
fn graph_relationship_schemata_are_edges() {
    for (schema, source, target) in [
        ("HdResolvesTo", "domain", "ipAddress"),
        ("HdUsesCertificate", "domain", "certificate"),
        ("HdSameAvatar", "subject", "object"),
        ("HdAppearsIn", "subject", "document"),
        ("HdProfileLink", "account", "page"),
    ] {
        let edge = model().get(schema).unwrap();
        assert!(edge.edge, "{schema}");
        assert_eq!(edge.source_prop().unwrap().name, source);
        assert_eq!(edge.target_prop().unwrap().name, target);
    }
}

#[test]
fn graph_reverse_properties_reach_ftm_schemata() {
    for (schema, prop) in [
        ("Video", "frames"),
        ("UserAccount", "sameAvatarAs"),
        ("Person", "appearsIn"), // range Thing reaches every descendant
        ("HdDomain", "resolvesTo"),
        ("UserAccount", "profileLinks"),
    ] {
        assert!(model().get(schema).unwrap().get(prop).is_some(), "{schema}.{prop}");
    }
}

#[test]
fn graph_every_strong_id_names_a_schema() {
    for strong in STRONG_IDS {
        assert!(model().get(strong.schema).is_some(), "{}", strong.schema);
        assert!(model().get(strong.family).is_some(), "{}", strong.family);
    }
}

#[test]
fn graph_extension_names_need_the_prefix() {
    let ftm: Vec<(&str, &str)> = heimdall_ftm::model::ftm_schema_files().to_vec();
    let error = Model::load(&ftm, "Person:\n  extends: [Thing]\n  properties: {}\n").unwrap_err();
    assert!(error.to_string().contains("must start with 'Hd'"), "{error}");
    assert!(Model::load(&ftm, EXTENSION_YAML).is_ok());
}

/// While `backend/` is in the repository the two copies of the extension file must not drift:
/// the Python one is the reference until the switch (ADR-0043). What is new in Rust comes on top.
#[test]
fn graph_extension_file_is_the_python_one() {
    let python = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../backend/heimdall/graph/schema/heimdall.yml");
    if let Ok(reference) = std::fs::read_to_string(python) {
        let read = |yaml: &str| serde_saphyr::from_str::<serde_json::Value>(yaml).unwrap();
        let mut ours = read(EXTENSION_YAML);
        let added = ours["HdGeolocation"]["properties"].as_object_mut().unwrap().remove("timeRange");
        assert!(added.is_some());
        assert_eq!(ours, read(&reference));
    }
}
