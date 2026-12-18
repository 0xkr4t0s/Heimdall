//! 03 §3 normalisation table, a test per row group (08 §3 Graph). Port of
//! `backend/tests/unit/test_normalize.py`; the test names are the Python ones.

#![allow(clippy::unwrap_used)]

use heimdall_ftm::normalize::{self as n, NormalizationError};
use pretty_assertions::assert_eq;

type Rule = fn(&str) -> Result<String, NormalizationError>;

fn check(rule: Rule, raw: &str, normalised: &str) {
    assert_eq!(rule(raw).unwrap(), normalised, "{raw}");
    assert_eq!(rule(normalised).unwrap(), normalised, "{normalised} (idempotent)");
}

#[test]
fn graph_url_normalisation() {
    for (raw, canonical) in [
        ("HTTPS://Example.COM/Path", "https://example.com/Path"), // scheme and host only
        ("https://example.com:443/a", "https://example.com/a"),   // default port
        ("http://example.com:80/", "http://example.com/"),
        ("https://example.com:8443/a", "https://example.com:8443/a"), // other ports stay
        ("https://example.com/a#section", "https://example.com/a"),   // fragment
        (
            "https://example.com/a?utm_source=x&utm_Medium=y&b=2&fbclid=1&gclid=2&igshid=3&si=4&a=1",
            "https://example.com/a?a=1&b=2",
        ), // tracking params, sorted query
        ("https://example.com/a/", "https://example.com/a"),          // trailing slash...
        ("https://example.com/", "https://example.com/"),             // ...except on the root
        ("https://example.com", "https://example.com/"),
        ("https://bücher.example/x", "https://xn--bcher-kva.example/x"), // IDNA
        ("https://example.com./x", "https://example.com/x"),             // trailing dot
        ("https://example.com/s?q=a+b&empty=", "https://example.com/s?empty=&q=a+b"),
        ("  https://example.com/a  ", "https://example.com/a"),
        ("mailto:someone@example.com", "mailto:someone@example.com"), // not http(s): unchanged
    ] {
        assert_eq!(n::canonical_url(raw), canonical, "{raw}");
        assert_eq!(n::canonical_url(canonical), canonical, "{canonical} (idempotent)");
    }
}

#[test]
fn graph_url_python_refuses_is_returned_trimmed() {
    // Python's `urlsplit` raises a plain ValueError here, which the Python rule lets through.
    for raw in [" https://[::1/x ", "http://[", "http://a]b/", "https://[::1]8080/x"] {
        assert_eq!(n::canonical_url(raw), raw.trim(), "{raw}");
    }
}

#[test]
fn graph_email_normalisation() {
    for (raw, normalised) in [
        ("  Alice@Example.COM ", "alice@example.com"),
        ("alice+osint@example.com", "alice+osint@example.com"), // +tag kept for the ID
        ("a.l.i.c.e@gmail.com", "a.l.i.c.e@gmail.com"),         // Gmail dots kept for the ID
        ("Cafe\u{301}@example.com", "caf\u{e9}@example.com"),   // NFC
        ("user@Bücher.example", "user@xn--bcher-kva.example"),  // IDNA host, as the domain rule
    ] {
        check(n::email, raw, normalised);
    }
}

#[test]
fn graph_email_canonical() {
    for (raw, canonical) in [
        ("Alice+osint@Example.com", "alice@example.com"),
        ("A.L.I.C.E+news@googlemail.com", "alice@gmail.com"),
        ("first.last@example.com", "first.last@example.com"), // dots only fold for Gmail
        ("+tag@example.com", "+tag@example.com"),             // nothing before the + to keep
    ] {
        assert_eq!(n::email_canonical(raw).unwrap(), canonical, "{raw}");
    }
}

#[test]
fn graph_domain_normalisation() {
    for (raw, normalised, registrable) in [
        ("Example.COM.", "example.com", "example.com"),
        ("www.example.co.uk", "www.example.co.uk", "example.co.uk"),
        ("bücher.example", "xn--bcher-kva.example", "xn--bcher-kva.example"),
        ("пример.рф", "xn--e1afmkfd.xn--p1ai", "xn--e1afmkfd.xn--p1ai"), // IDN TLD
        ("www.xn--e1afmkfd.xn--p1ai", "www.xn--e1afmkfd.xn--p1ai", "xn--e1afmkfd.xn--p1ai"), // punycode in
        ("someone.github.io", "someone.github.io", "someone.github.io"), // private suffix counts
        ("_dmarc.example.com", "_dmarc.example.com", "example.com"),
    ] {
        check(n::domain, raw, normalised);
        assert_eq!(n::registrable_domain(raw).unwrap().as_deref(), Some(registrable), "{raw}");
    }
}

#[test]
fn graph_registrable_domain_of_a_public_suffix_is_none() {
    assert_eq!(n::registrable_domain("co.uk").unwrap(), None);
}

#[test]
fn graph_phone_normalisation() {
    for (raw, region, e164) in [
        ("+44 20 7946 0958", None, "+442079460958"),
        ("020 7946 0958", Some("GB"), "+442079460958"),
        ("(202) 555-0143", Some("us"), "+12025550143"),
        ("+61 (0)2 9374 4000", None, "+61293744000"),
        ("00 33 1 42 68 53 00", Some("FR"), "+33142685300"), // international prefix
    ] {
        assert_eq!(n::phone(raw, region).unwrap(), e164, "{raw}");
        assert_eq!(n::phone(e164, None).unwrap(), e164);
    }
}

#[test]
fn graph_username_normalisation() {
    for (raw, found, canonical) in [
        ("  JohnDoe ", "JohnDoe", "johndoe"),
        ("@JohnDoe", "JohnDoe", "johndoe"),
        ("john.doe_99", "john.doe_99", "john.doe_99"),
    ] {
        assert_eq!(n::username(raw).unwrap(), found);
        assert_eq!(n::username_canonical(raw).unwrap(), canonical);
    }
}

#[test]
fn graph_ip_normalisation() {
    for (raw, normalised) in [
        (" 192.0.2.1 ", "192.0.2.1"),
        ("2001:0DB8:0000:0000:0000:0000:0000:0001", "2001:db8::1"),
        ("::ffff:192.0.2.1", "192.0.2.1"), // IPv4-mapped
    ] {
        check(n::ip, raw, normalised);
    }
}

#[test]
fn graph_vessel_normalisation() {
    for (imo, mmsi, strong_id) in [
        (Some("IMO 9074729"), Some("353136000"), "imo:9074729"), // IMO wins when known
        (Some("9074729"), None, "imo:9074729"),
        (None, Some(" 353136000 "), "mmsi:353136000"),
    ] {
        assert_eq!(n::vessel(imo, mmsi).unwrap(), strong_id);
    }
}

#[test]
fn graph_aircraft_normalisation() {
    check(n::icao24, "4CA7B4", "4ca7b4");
    check(n::icao24, " 3c6444 ", "3c6444");
}

#[test]
fn graph_company_normalisation() {
    for (jurisdiction, number, lei, strong_id) in [
        (Some("GB"), Some("00445790"), None, "gb:00445790"), // leading zeros kept
        (Some("us_de"), Some("123 456-7"), None, "us-de:1234567"),
        (Some("GB"), Some("00445790"), Some("2138 00WSGIIZCXF1P5 72"), "lei:213800WSGIIZCXF1P572"), // LEI wins
        (None, None, Some("529900T8BM49AURSDO55"), "lei:529900T8BM49AURSDO55"),
    ] {
        assert_eq!(n::company(jurisdiction, number, lei).unwrap(), strong_id);
    }
}

const ONION: &str = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad";

#[test]
fn graph_onion_normalisation() {
    let address = format!("{ONION}.onion");
    check(n::onion, &address, &address);
    check(n::onion, &format!("http://www.{}.onion/path", ONION.to_uppercase()), &address);
}

#[test]
fn graph_sha256_normalisation() {
    let digest = format!("{}CD", "AB:".repeat(31));
    assert_eq!(n::sha256_hex(&digest).unwrap(), format!("{}cd", "ab".repeat(31)));
}

#[test]
fn graph_normalisation_rejects_bad_input() {
    let phone: Rule = |value| n::phone(value, None);
    let long_label = format!("{}.example", "a".repeat(64));
    let cases: [(Rule, &str); 17] = [
        (n::email, "not-an-email"),
        (n::email, "a@b@example.com"),
        (n::email, "alice@exa mple.com"),
        (n::domain, "-bad-.example"),
        (n::domain, &long_label),
        (n::domain, "exa mple.com"),
        (phone, "12345"),
        (phone, "020 7946 0958"), // national format without a region
        (n::username, "   "),
        (n::ip, "300.1.1.1"),
        (n::imo, "9074728"), // check digit
        (n::mmsi, "12345"),
        (n::icao24, "~4ca7b4"),           // non-ICAO (TIS-B) address
        (n::lei, "529900T8BM49AURSDO56"), // check digits
        (n::jurisdiction, "Great Britain"),
        (n::sha256_hex, "abc"),
        (n::onion, "expyuzz4wqqyqhjn.onion"), // v2
    ];
    for (rule, raw) in cases {
        assert!(rule(raw).is_err(), "{raw}");
    }
}

#[test]
fn graph_normalisation_errors_name_the_value() {
    // The message is what the API shows for a 422, with the value as Python's `repr` prints it.
    assert_eq!(n::ip("300.1.1.1").unwrap_err().to_string(), "not an IP address: '300.1.1.1'");
    assert_eq!(n::domain("it's bad").unwrap_err().to_string(), "not a domain: \"it's bad\"");
    assert_eq!(n::platform("  ").unwrap_err().to_string(), "empty platform");
}

#[test]
fn graph_company_and_vessel_need_an_identifier() {
    assert!(n::company(Some("GB"), None, None).is_err());
    assert!(n::vessel(None, None).is_err());
}

#[test]
fn icann_registered_domain_ignores_private_suffixes() {
    for (raw, registered) in [
        ("myapp.herokuapp.com", Some("herokuapp.com")),
        ("user.github.io", Some("github.io")),
        ("github.io", Some("github.io")),
        ("www.example.co.uk", Some("example.co.uk")),
        ("co.uk", None),
    ] {
        assert_eq!(n::icann_registered_domain(raw).unwrap().as_deref(), registered, "{raw}");
    }
}
