//! 03 §3 entity IDs and fingerprints. Port of `backend/tests/unit/test_graph_identity.py`; the
//! test names are the Python ones.

#![allow(clippy::unwrap_used)]

use heimdall_ftm::identity::{IdentityError, entity_id, fingerprint, strong_key};
use heimdall_ftm::props::Props;
use pretty_assertions::assert_eq;

const CASE_A: &str = "01JCASEA0000000000000000AA";
const CASE_B: &str = "01JCASEB0000000000000000BB";

fn props(pairs: &[(&str, &str)]) -> Props {
    pairs.iter().map(|(name, value)| (*name, [*value])).collect()
}

#[test]
fn graph_same_thing_in_a_case_gets_one_id() {
    let a = entity_id(CASE_A, "HdDomain", &props(&[("name", "Example.COM.")])).unwrap();
    let b = entity_id(CASE_A, "HdDomain", &props(&[("name", "example.com")])).unwrap();
    assert_eq!(a, b);
    assert!(a.starts_with("hd-") && a.len() == 3 + 40, "{a}");
}

#[test]
fn graph_ids_are_case_scoped_and_fingerprints_are_not() {
    let given = props(&[("service", "GitHub"), ("username", "@JohnDoe")]);
    assert_ne!(
        entity_id(CASE_A, "UserAccount", &given).unwrap(),
        entity_id(CASE_B, "UserAccount", &given).unwrap()
    );
    let same = props(&[("service", "github"), ("username", "johndoe")]);
    assert_eq!(fingerprint("UserAccount", &given).unwrap(), fingerprint("UserAccount", &same).unwrap());
}

#[test]
fn graph_schema_is_part_of_the_id_and_family_of_the_fingerprint() {
    let given = props(&[("jurisdiction", "GB"), ("registrationNumber", "00445790")]);
    assert_ne!(
        entity_id(CASE_A, "Company", &given).unwrap(),
        entity_id(CASE_A, "Organization", &given).unwrap()
    );
    assert_eq!(fingerprint("Company", &given).unwrap(), fingerprint("LegalEntity", &given).unwrap());
    assert!(fingerprint("Company", &given).unwrap().is_some());
}

#[test]
fn graph_entity_without_strong_id_gets_a_ulid() {
    let given = props(&[("name", "Jane Doe")]);
    let (a, b) = (entity_id(CASE_A, "Person", &given).unwrap(), entity_id(CASE_A, "Person", &given).unwrap());
    assert!(a.starts_with("hd-u-") && a != b);
    assert_eq!(fingerprint("Person", &given).unwrap(), None);
    // strong ID missing
    assert!(entity_id(CASE_A, "Company", &props(&[("name", "Acme")])).unwrap().starts_with("hd-u-"));
}

/// A schema, its props, and the strong key they give.
type StrongKeyCase<'a> = (&'a str, Vec<(&'a str, &'a str)>, Option<Vec<&'a str>>);

#[test]
fn graph_strong_keys() {
    let ab = "AB".repeat(32);
    let cases: Vec<StrongKeyCase<'_>> = vec![
        ("HdDomain", vec![("name", "Bücher.example")], Some(vec!["xn--bcher-kva.example"])),
        ("HdIpAddress", vec![("ipAddress", "2001:DB8::0001")], Some(vec!["2001:db8::1"])),
        (
            "HdCertificate",
            vec![("sha256", &ab)],
            Some(vec!["abababababababababababababababababababababababababababababababab"]),
        ),
        (
            "HdDnsRecord",
            vec![("domain", "hd-d"), ("rrtype", "mx"), ("value", "10 Mail.Example.com.")],
            Some(vec!["hd-d", "MX", "mail.example.com"]),
        ),
        (
            "HdDnsRecord",
            vec![("domain", "hd-d"), ("rrtype", "TXT"), ("value", "v=spf1 -all")],
            Some(vec!["hd-d", "TXT", "v=spf1 -all"]),
        ),
        ("HdResolvesTo", vec![("domain", "hd-d"), ("ipAddress", "hd-ip")], Some(vec!["hd-d", "hd-ip"])),
        (
            "UnknownLink",
            vec![("subject", "hd-p"), ("object", "hd-d"), ("role", " Registrant")],
            Some(vec!["hd-p", "hd-d", "registrant"]),
        ),
        ("UnknownLink", vec![("subject", "hd-p"), ("object", "hd-d")], None),
        ("HdBreach", vec![("source", "HIBP"), ("name", "  Adobe ")], Some(vec!["hibp", "adobe"])),
        (
            "HdWebResult",
            vec![("url", "https://Example.com/a?utm_source=x")],
            Some(vec!["https://example.com/a"]),
        ),
        ("HdMediaFrame", vec![("sourceMedia", "hd-v"), ("offsetMs", "1500.0")], Some(vec!["hd-v", "1500"])),
        ("HdProfileLink", vec![("account", "hd-a"), ("page", "hd-p")], Some(vec!["hd-a", "hd-p"])),
        (
            "HdGeolocation",
            vec![("subject", "hd-img"), ("investigation", "01J"), ("latitude", "1")],
            Some(vec!["hd-img", "01J"]),
        ),
        ("HdGeolocation", vec![("subject", "hd-img"), ("latitude", "1")], None),
        (
            "UserAccount",
            vec![("service", "GitHub"), ("username", "Alice_Dev")],
            Some(vec!["github", "alice_dev"]),
        ),
        ("HdConflictEvent", vec![("source", "GDELT"), ("sourceEventId", "123")], Some(vec!["gdelt", "123"])),
        ("HdAirplane", vec![("icao24", "4CA7B4")], Some(vec!["4ca7b4"])),
        ("HdUsesCertificate", vec![("domain", "hd-d"), ("certificate", "hd-c")], Some(vec!["hd-d", "hd-c"])),
        ("Vessel", vec![("imoNumber", "9074729"), ("mmsi", "353136000")], Some(vec!["imo:9074729"])),
        ("Company", vec![("leiCode", "529900T8BM49AURSDO55")], Some(vec!["lei:529900T8BM49AURSDO55"])),
        ("HdAreaOfInterest", vec![("name", "Port")], None),
    ];
    for (schema, given, key) in cases {
        let want: Option<Vec<String>> = key.map(|parts| parts.into_iter().map(str::to_owned).collect());
        assert_eq!(strong_key(schema, &props(&given)).unwrap(), want, "{schema} {given:?}");
    }
}

#[test]
fn graph_malformed_strong_id_raises() {
    let bad = entity_id(CASE_A, "HdIpAddress", &props(&[("ipAddress", "not-an-ip")]));
    assert!(matches!(bad, Err(IdentityError::Normalization(_))), "{bad:?}");
    let unknown = entity_id(CASE_A, "NoSuchSchema", &Props::new());
    assert_eq!(unknown, Err(IdentityError::UnknownSchema("NoSuchSchema".to_owned())));
}

#[test]
fn graph_media_frame_offsets_are_whole_milliseconds() {
    // `str(int(float(text)))` in the Python code: cut towards zero, any spelling `float()` reads.
    for (offset, want) in [
        ("1500.9", "1500"),
        ("-0.5", "0"),
        ("1e3", "1000"),
        (" 1_0 ", "10"),
        ("١٢", "12"),
        ("1e22", "10000000000000000000000"),
    ] {
        let key =
            strong_key("HdMediaFrame", &props(&[("sourceMedia", "hd-v"), ("offsetMs", offset)])).unwrap();
        assert_eq!(key, Some(vec!["hd-v".to_owned(), want.to_owned()]), "{offset}");
    }
    for offset in ["soon", "nan", "inf", "1_", "0x10"] {
        let key = strong_key("HdMediaFrame", &props(&[("sourceMedia", "hd-v"), ("offsetMs", offset)]));
        assert!(matches!(key, Err(IdentityError::Normalization(_))), "{offset}: {key:?}");
    }
}
