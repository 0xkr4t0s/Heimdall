"""03 §3 normalisation table, a parametrised test per row (08 §3 Graph)."""

from __future__ import annotations

from collections.abc import Callable

import pytest

from heimdall.graph import normalize as n
from heimdall.graph.normalize import NormalizationError, canonical_url


@pytest.mark.parametrize(
    ("raw", "canonical"),
    [
        ("HTTPS://Example.COM/Path", "https://example.com/Path"),  # scheme and host only
        ("https://example.com:443/a", "https://example.com/a"),  # default port
        ("http://example.com:80/", "http://example.com/"),
        ("https://example.com:8443/a", "https://example.com:8443/a"),  # other ports stay
        ("https://example.com/a#section", "https://example.com/a"),  # fragment
        (
            "https://example.com/a?utm_source=x&utm_Medium=y&b=2&fbclid=1&gclid=2&igshid=3&si=4&a=1",
            "https://example.com/a?a=1&b=2",
        ),  # tracking params, sorted query
        ("https://example.com/a/", "https://example.com/a"),  # trailing slash...
        ("https://example.com/", "https://example.com/"),  # ...except on the root
        ("https://example.com", "https://example.com/"),
        ("https://bücher.example/x", "https://xn--bcher-kva.example/x"),  # IDNA
        ("https://example.com./x", "https://example.com/x"),  # trailing dot
        ("https://example.com/s?q=a+b&empty=", "https://example.com/s?empty=&q=a+b"),
        ("  https://example.com/a  ", "https://example.com/a"),
        ("mailto:someone@example.com", "mailto:someone@example.com"),  # not http(s): unchanged
    ],
)
def test_graph_url_normalisation(raw: str, canonical: str) -> None:
    assert canonical_url(raw) == canonical
    assert canonical_url(canonical) == canonical  # idempotent


def _check(rule: Callable[[str], str], raw: str, normalised: str) -> None:
    assert rule(raw) == normalised
    assert rule(normalised) == normalised  # idempotent


@pytest.mark.parametrize(
    ("raw", "normalised"),
    [
        ("  Alice@Example.COM ", "alice@example.com"),
        ("alice+osint@example.com", "alice+osint@example.com"),  # +tag kept for the ID
        ("a.l.i.c.e@gmail.com", "a.l.i.c.e@gmail.com"),  # Gmail dots kept for the ID
        ("Cafe\u0301@example.com", "caf\u00e9@example.com"),  # NFC
        ("user@Bücher.example", "user@xn--bcher-kva.example"),  # IDNA host, as the domain rule
    ],
)
def test_graph_email_normalisation(raw: str, normalised: str) -> None:
    _check(n.email, raw, normalised)


@pytest.mark.parametrize(
    ("raw", "canonical"),
    [
        ("Alice+osint@Example.com", "alice@example.com"),
        ("A.L.I.C.E+news@googlemail.com", "alice@gmail.com"),
        ("first.last@example.com", "first.last@example.com"),  # dots only fold for Gmail
        ("+tag@example.com", "+tag@example.com"),  # nothing before the + to keep
    ],
)
def test_graph_email_canonical(raw: str, canonical: str) -> None:
    assert n.email_canonical(raw) == canonical


@pytest.mark.parametrize(
    ("raw", "normalised", "registrable"),
    [
        ("Example.COM.", "example.com", "example.com"),
        ("www.example.co.uk", "www.example.co.uk", "example.co.uk"),
        ("bücher.example", "xn--bcher-kva.example", "xn--bcher-kva.example"),
        ("пример.рф", "xn--e1afmkfd.xn--p1ai", "xn--e1afmkfd.xn--p1ai"),  # IDN TLD
        ("www.xn--e1afmkfd.xn--p1ai", "www.xn--e1afmkfd.xn--p1ai", "xn--e1afmkfd.xn--p1ai"),  # punycode in
        ("someone.github.io", "someone.github.io", "someone.github.io"),  # private suffix counts
        ("_dmarc.example.com", "_dmarc.example.com", "example.com"),
    ],
)
def test_graph_domain_normalisation(raw: str, normalised: str, registrable: str) -> None:
    _check(n.domain, raw, normalised)
    assert n.registrable_domain(raw) == registrable


def test_graph_registrable_domain_of_a_public_suffix_is_none() -> None:
    assert n.registrable_domain("co.uk") is None


@pytest.mark.parametrize(
    ("raw", "region", "e164"),
    [
        ("+44 20 7946 0958", None, "+442079460958"),
        ("020 7946 0958", "GB", "+442079460958"),
        ("(202) 555-0143", "us", "+12025550143"),
        ("+61 (0)2 9374 4000", None, "+61293744000"),
        ("00 33 1 42 68 53 00", "FR", "+33142685300"),  # international prefix
    ],
)
def test_graph_phone_normalisation(raw: str, region: str | None, e164: str) -> None:
    assert n.phone(raw, region) == e164
    assert n.phone(e164) == e164


@pytest.mark.parametrize(
    ("raw", "found", "canonical"),
    [
        ("  JohnDoe ", "JohnDoe", "johndoe"),
        ("@JohnDoe", "JohnDoe", "johndoe"),
        ("john.doe_99", "john.doe_99", "john.doe_99"),
    ],
)
def test_graph_username_normalisation(raw: str, found: str, canonical: str) -> None:
    assert n.username(raw) == found
    assert n.username_canonical(raw) == canonical


@pytest.mark.parametrize(
    ("raw", "normalised"),
    [
        (" 192.0.2.1 ", "192.0.2.1"),
        ("2001:0DB8:0000:0000:0000:0000:0000:0001", "2001:db8::1"),
        ("::ffff:192.0.2.1", "192.0.2.1"),  # IPv4-mapped
    ],
)
def test_graph_ip_normalisation(raw: str, normalised: str) -> None:
    _check(n.ip, raw, normalised)


@pytest.mark.parametrize(
    ("imo", "mmsi", "strong_id"),
    [
        ("IMO 9074729", "353136000", "imo:9074729"),  # IMO wins when known
        ("9074729", None, "imo:9074729"),
        (None, " 353136000 ", "mmsi:353136000"),
    ],
)
def test_graph_vessel_normalisation(imo: str | None, mmsi: str | None, strong_id: str) -> None:
    assert n.vessel(imo, mmsi) == strong_id


@pytest.mark.parametrize(("raw", "normalised"), [("4CA7B4", "4ca7b4"), (" 3c6444 ", "3c6444")])
def test_graph_aircraft_normalisation(raw: str, normalised: str) -> None:
    _check(n.icao24, raw, normalised)


@pytest.mark.parametrize(
    ("jurisdiction", "number", "lei", "strong_id"),
    [
        ("GB", "00445790", None, "gb:00445790"),  # leading zeros kept
        ("us_de", "123 456-7", None, "us-de:1234567"),
        ("GB", "00445790", "2138 00WSGIIZCXF1P5 72", "lei:213800WSGIIZCXF1P572"),  # LEI wins
        (None, None, "529900T8BM49AURSDO55", "lei:529900T8BM49AURSDO55"),
    ],
)
def test_graph_company_normalisation(
    jurisdiction: str | None, number: str | None, lei: str | None, strong_id: str
) -> None:
    assert n.company(jurisdiction, number, lei) == strong_id


ONION = "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad"


@pytest.mark.parametrize(
    ("raw", "normalised"),
    [
        (f"{ONION}.onion", f"{ONION}.onion"),
        (f"http://www.{ONION.upper()}.onion/path", f"{ONION}.onion"),
    ],
)
def test_graph_onion_normalisation(raw: str, normalised: str) -> None:
    _check(n.onion, raw, normalised)


def test_graph_sha256_normalisation() -> None:
    digest = "AB:" * 31 + "CD"
    assert n.sha256_hex(digest) == "ab" * 31 + "cd"


@pytest.mark.parametrize(
    ("rule", "raw"),
    [
        (n.email, "not-an-email"),
        (n.email, "a@b@example.com"),
        (n.email, "alice@exa mple.com"),
        (n.domain, "-bad-.example"),
        (n.domain, "a" * 64 + ".example"),
        (n.domain, "exa mple.com"),
        (n.phone, "12345"),
        (n.phone, "020 7946 0958"),  # national format without a region
        (n.username, "   "),
        (n.ip, "300.1.1.1"),
        (n.imo, "9074728"),  # check digit
        (n.mmsi, "12345"),
        (n.icao24, "~4ca7b4"),  # non-ICAO (TIS-B) address
        (n.lei, "529900T8BM49AURSDO56"),  # check digits
        (n.jurisdiction, "Great Britain"),
        (n.sha256_hex, "abc"),
        (n.onion, "expyuzz4wqqyqhjn.onion"),  # v2
    ],
)
def test_graph_normalisation_rejects_bad_input(rule: Callable[[str], str], raw: str) -> None:
    with pytest.raises(NormalizationError):
        rule(raw)


def test_graph_company_and_vessel_need_an_identifier() -> None:
    with pytest.raises(NormalizationError):
        n.company("GB", None, None)
    with pytest.raises(NormalizationError):
        n.vessel(None, None)


@pytest.mark.parametrize(
    ("raw", "registered"),
    [
        ("myapp.herokuapp.com", "herokuapp.com"),
        ("user.github.io", "github.io"),
        ("github.io", "github.io"),
        ("www.example.co.uk", "example.co.uk"),
        ("co.uk", None),
    ],
)
def test_icann_registered_domain_ignores_private_suffixes(raw: str, registered: str | None) -> None:
    assert n.icann_registered_domain(raw) == registered
