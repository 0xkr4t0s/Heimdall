"""03 §3 entity IDs and fingerprints."""

from __future__ import annotations

import pytest

from heimdall.graph.identity import entity_id, fingerprint, strong_key
from heimdall.graph.normalize import NormalizationError

CASE_A, CASE_B = "01JCASEA0000000000000000AA", "01JCASEB0000000000000000BB"


def test_graph_same_thing_in_a_case_gets_one_id() -> None:
    a = entity_id(CASE_A, "HdDomain", {"name": "Example.COM."})
    b = entity_id(CASE_A, "HdDomain", {"name": ["example.com"]})
    assert a == b
    assert a.startswith("hd-") and len(a) == 3 + 40


def test_graph_ids_are_case_scoped_and_fingerprints_are_not() -> None:
    props = {"service": "GitHub", "username": "@JohnDoe"}
    assert entity_id(CASE_A, "UserAccount", props) != entity_id(CASE_B, "UserAccount", props)
    assert fingerprint("UserAccount", props) == fingerprint(
        "UserAccount", {"service": "github", "username": "johndoe"}
    )


def test_graph_schema_is_part_of_the_id_and_family_of_the_fingerprint() -> None:
    props = {"jurisdiction": "GB", "registrationNumber": "00445790"}
    assert entity_id(CASE_A, "Company", props) != entity_id(CASE_A, "Organization", props)
    assert fingerprint("Company", props) == fingerprint("LegalEntity", props)


def test_graph_entity_without_strong_id_gets_a_ulid() -> None:
    a = entity_id(CASE_A, "Person", {"name": "Jane Doe"})
    b = entity_id(CASE_A, "Person", {"name": "Jane Doe"})
    assert a.startswith("hd-u-") and a != b
    assert fingerprint("Person", {"name": "Jane Doe"}) is None
    assert entity_id(CASE_A, "Company", {"name": "Acme"}).startswith("hd-u-")  # strong ID missing


@pytest.mark.parametrize(
    ("schema", "props", "key"),
    [
        ("HdDomain", {"name": "Bücher.example"}, ("xn--bcher-kva.example",)),
        ("HdIpAddress", {"ipAddress": "2001:DB8::0001"}, ("2001:db8::1",)),
        ("HdCertificate", {"sha256": "AB" * 32}, ("ab" * 32,)),
        ("HdDnsRecord", {"domain": "hd-d", "rrtype": "mx", "value": "10 Mail.Example.com."},
         ("hd-d", "MX", "mail.example.com")),
        ("HdDnsRecord", {"domain": "hd-d", "rrtype": "TXT", "value": "v=spf1 -all"},
         ("hd-d", "TXT", "v=spf1 -all")),
        ("HdResolvesTo", {"domain": "hd-d", "ipAddress": "hd-ip"}, ("hd-d", "hd-ip")),
        ("UnknownLink", {"subject": "hd-p", "object": "hd-d", "role": " Registrant"},
         ("hd-p", "hd-d", "registrant")),
        ("UnknownLink", {"subject": "hd-p", "object": "hd-d"}, None),
        ("HdBreach", {"source": "HIBP", "name": "  Adobe "}, ("hibp", "adobe")),
        ("HdWebResult", {"url": "https://Example.com/a?utm_source=x"}, ("https://example.com/a",)),
        ("HdMediaFrame", {"sourceMedia": "hd-v", "offsetMs": "1500.0"}, ("hd-v", "1500")),
        ("HdProfileLink", {"account": "hd-a", "page": "hd-p"}, ("hd-a", "hd-p")),
        ("HdGeolocation", {"subject": "hd-img", "investigation": "01J", "latitude": "1"}, ("hd-img", "01J")),
        ("HdGeolocation", {"subject": "hd-img", "latitude": "1"}, None),
        ("UserAccount", {"service": "GitHub", "username": "Alice_Dev"}, ("github", "alice_dev")),
        ("HdConflictEvent", {"source": "GDELT", "sourceEventId": "123"}, ("gdelt", "123")),
        ("HdAirplane", {"icao24": "4CA7B4"}, ("4ca7b4",)),
        ("HdUsesCertificate", {"domain": "hd-d", "certificate": "hd-c"}, ("hd-d", "hd-c")),
        ("Vessel", {"imoNumber": "9074729", "mmsi": "353136000"}, ("imo:9074729",)),
        ("Company", {"leiCode": "529900T8BM49AURSDO55"}, ("lei:529900T8BM49AURSDO55",)),
        ("HdAreaOfInterest", {"name": "Port"}, None),
    ],
)  # fmt: skip
def test_graph_strong_keys(schema: str, props: dict[str, str], key: tuple[str, ...] | None) -> None:
    assert strong_key(schema, props) == key


def test_graph_malformed_strong_id_raises() -> None:
    with pytest.raises(NormalizationError):
        entity_id(CASE_A, "HdIpAddress", {"ipAddress": "not-an-ip"})
    with pytest.raises(KeyError):
        entity_id(CASE_A, "NoSuchSchema", {})
