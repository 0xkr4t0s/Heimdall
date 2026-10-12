"""ti_crtsh (TI-001): CT entries and subdomains from crt.sh, certificates fingerprinted and linked.

The JSON fixtures follow crt.sh's `output=json` shape (one object per CT entry, identities one per
line in `name_value`) with documentation names and made-up IDs; the PEM is a throwaway self-signed
certificate. The canary checks the shape against the live service.
"""

from __future__ import annotations

from pathlib import Path

import httpx
import pytest
from pydantic import ValidationError

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_crtsh import ADAPTER
from heimdall.adapters.ti_crtsh.adapter import CrtShInput
from heimdall.adapters.ti_crtsh.parse import (
    CtCertificate,
    CtSubdomain,
    der_of,
    fingerprint,
    host_name,
    is_precertificate,
    parse_entries,
    subdomains,
)
from heimdall.core.errors import ParseError, RateLimited, SourceUnavailable, Timeout

FIXTURES = Path(__file__).with_name("fixtures")
APEX = (FIXTURES / "2026-10-12_q_example.com.json").read_bytes()
WILDCARD = (FIXTURES / "2026-10-12_q_wildcard.example.com.json").read_bytes()
PEM = (FIXTURES / "2026-10-12_cert_9001.pem").read_bytes()
PRECERT = (FIXTURES / "2026-10-12_precert_9002.pem").read_bytes()  # carries the CT poison extension
PEM_SHA256 = (
    "6e060eb8504f062fdadc1a3c6adc730eba2b8b6b1c01d4ebbe57fc4e1aef145b"  # openssl x509 -fingerprint -sha256
)


# ---- parse.py ----


def test_ti001_parse_entries_one_per_crtsh_id() -> None:
    entries = parse_entries(APEX)
    assert [e.id for e in entries] == [9001, 8001]  # 8001 is listed twice
    assert entries[0].identities == ["www.example.com", "example.com"]
    assert entries[0].not_before is not None and entries[0].not_before.isoformat() == "2026-09-20T07:32:51"


def test_ti001_subdomains_in_scope_newest_first() -> None:
    entries = parse_entries(APEX) + parse_entries(WILDCARD)[1:]
    subs = subdomains(entries, "example.com")
    assert [s.name for s in subs] == [
        "dev.example.com",  # *.dev.example.com, valid until 2027-07-01
        "mail.example.com",  # listed twice on 9002 in two spellings, counted once
        "example.com",
        "www.example.com",
        "cdn.example.com",
    ]
    by_name = {s.name: s for s in subs}
    assert by_name["dev.example.com"].wildcard and not by_name["mail.example.com"].wildcard
    assert by_name["mail.example.com"].certificates == 1
    root = by_name["example.com"]
    assert root.wildcard and root.certificates == 2  # *.example.com on 8001
    assert root.earliest_not_before is not None and root.earliest_not_before.year == 2024
    # e-mail addresses, IP addresses and other customers' names on a shared certificate are left out
    assert not {"other-customer.net", "192.0.2.10", "sni.cdn.example-hosting.net"} & set(by_name)


def test_ti001_parse_empty_and_error_pages() -> None:
    assert parse_entries((FIXTURES / "2026-10-12_q_empty.json").read_bytes()) == []
    with pytest.raises(ParseError):
        parse_entries((FIXTURES / "2026-10-12_crtsh_error.html").read_bytes())
    with pytest.raises(ParseError):
        parse_entries(b'{"id": 1}')


def test_ti001_certificate_fingerprint_is_sha256_of_der() -> None:
    der = der_of(PEM)
    assert fingerprint(der) == PEM_SHA256
    assert not is_precertificate(der) and is_precertificate(der_of(PRECERT))
    assert der_of(der) == der  # already DER
    with pytest.raises(ParseError):
        der_of(b"<html>not found</html>")


@pytest.mark.parametrize(
    ("identity", "expected"),
    [
        ("WWW.Example.com.", ("www.example.com", False)),
        ("*.example.com", ("example.com", True)),
        ("admin@example.com", None),
        ("192.0.2.10", None),
        ("localhost", None),
        ("foo.*.example.com", None),
    ],
)
def test_host_names(identity: str, expected: tuple[str, bool] | None) -> None:
    assert host_name(identity) == expected


@pytest.mark.parametrize("bad", ["com", "github.io", "admin@example.com", "192.0.2.10", "not a domain"])
def test_input_refuses_what_is_not_a_domain(bad: str) -> None:
    with pytest.raises(ValidationError, match=r"not a domain|public suffix"):
        CrtShInput(domain=bad)


def test_graph007_pivots_from_a_domain_entity() -> None:
    field = ADAPTER.meta.pivot["HdDomain"]
    assert CrtShInput.model_validate({field: "*.Example.COM."}).domain == "example.com"


# ---- contract ----


def crtsh(
    answers: dict[str, httpx.Response] | None = None,
    certs: dict[str, httpx.Response] | None = None,
    seen: list[httpx.Request] | None = None,
) -> httpx.MockTransport:
    answers = answers or {}
    certs = certs or {}

    def handler(request: httpx.Request) -> httpx.Response:
        assert request.url.host == "crt.sh"
        if seen is not None:
            seen.append(request)
        q, d = request.url.params.get("q"), request.url.params.get("d")
        if q is not None:
            default = APEX if q == "example.com" else WILDCARD
            return answers.get(q, httpx.Response(200, content=default))
        assert d is not None
        return certs.get(d, httpx.Response(200, content=PEM))

    return httpx.MockTransport(handler)


def ctx_with(transport: httpx.MockTransport) -> FakeContext:
    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=transport))


async def test_ti001_contract_domains_certificates_and_links() -> None:
    seen: list[httpx.Request] = []
    missing = {
        "9002": httpx.Response(200, content=PRECERT),
        "9003": httpx.Response(503),
        "8001": httpx.Response(404),
    }
    transport = crtsh(certs=missing, seen=seen)
    ctx = ctx_with(transport)
    summary = await ADAPTER.run(ctx, CrtShInput(domain="example.com"))

    queries = [r.url.params for r in seen if "q" in r.url.params]
    assert [p["q"] for p in queries] == ["example.com", "%.example.com"]
    assert all(p["output"] == "json" and p["deduplicate"] == "Y" and "exclude" not in p for p in queries)
    assert [r.url.params["d"] for r in seen if "d" in r.url.params] == [
        "9001",
        "9002",
        "9003",
        "8001",
    ]  # newest first
    assert ctx.tokens == 0  # ctx.http takes the rate-limit token for each request, not the adapter

    # evidence: both JSON answers and the two certificates that came back
    assert [c["source_url"] for c in ctx.captures] == [
        "https://crt.sh/?q=example.com&output=json&deduplicate=Y",
        "https://crt.sh/?q=%25.example.com&output=json&deduplicate=Y",
        "https://crt.sh/?d=9001",
        "https://crt.sh/?d=9002",
    ]
    apex_json, wildcard_json, pem, precert_pem = (c["sha256"] for c in ctx.captures)

    subs = [r for r in ctx.results if isinstance(r, CtSubdomain)]
    certs = [r for r in ctx.results if isinstance(r, CtCertificate)]
    assert {s.name for s in subs} == {
        "example.com",
        "www.example.com",
        "mail.example.com",
        "dev.example.com",
        "cdn.example.com",
    }
    assert [(c.crtsh_id, c.precertificate) for c in certs] == [(9001, False), (9002, True)]
    assert certs[0].sha256 == PEM_SHA256 and certs[0].evidence_sha256 == pem
    assert certs[1].evidence_sha256 == precert_pem

    by_schema: dict[str, list[dict[str, object]]] = {}
    for emit in ctx.emits:
        by_schema.setdefault(str(emit["schema"]), []).append(emit)
    domains = {e["props"]["name"]: e for e in by_schema["HdDomain"]}  # type: ignore[index]
    assert set(domains) == {s.name for s in subs}
    assert domains["mail.example.com"]["props"]["registrableDomain"] == "example.com"  # type: ignore[index]
    assert domains["mail.example.com"]["evidence"].sha256 == wildcard_json  # type: ignore[union-attr]
    assert domains["example.com"]["evidence"].sha256 == apex_json  # type: ignore[union-attr]

    # only the certificate makes the graph (a precertificate's fingerprint isn't the served cert's);
    # its fingerprint cites the PEM, everything crt.sh's JSON told us cites that answer
    fingerprinted, listed = by_schema["HdCertificate"]
    assert fingerprinted["props"] == {"sha256": PEM_SHA256}
    assert fingerprinted["evidence"].sha256 == pem  # type: ignore[union-attr]
    assert listed["id"] == fingerprinted["id"]
    assert listed["evidence"].sha256 == apex_json  # type: ignore[union-attr]
    cert = fingerprinted
    cert_entity = ctx.entities[str(cert["id"])]
    assert cert_entity.props["sha256"] == [PEM_SHA256]
    assert cert_entity.props["ctLogIds"] == ["crt.sh:9001"]
    assert cert_entity.props["issuer"] == ["C=US, O=Let's Encrypt, CN=R11"]
    assert sorted(cert_entity.props["sans"]) == ["example.com", "www.example.com"]
    assert cert_entity.props["notAfter"] == ["2026-12-19T07:32:50"]

    links = {ctx.entities[str(e["id"])].props["domain"][0] for e in by_schema["HdUsesCertificate"]}
    assert links == {domains["example.com"]["id"], domains["www.example.com"]["id"]}
    assert all(e["props"]["certificate"] == cert["id"] for e in by_schema["HdUsesCertificate"])  # type: ignore[index]
    assert all(e["evidence"].sha256 == apex_json for e in by_schema["HdUsesCertificate"])  # type: ignore[union-attr]

    assert summary.results == 7 and summary.evidence == 4
    assert summary.message == "4 CT entries, 5 names, 1 certificates added, 1 precertificates listed only"

    # a second run lands on the same entities, edges included
    before = set(ctx.entities)
    await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    assert set(ctx.entities) == before


async def test_ti001_limits_and_expired_filter() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(crtsh(seen=seen))
    summary = await ADAPTER.run(
        ctx, CrtShInput(domain="example.com", include_expired=False, max_certificates=0, max_subdomains=2)
    )
    assert all(r.url.params["exclude"] == "expired" for r in seen)
    assert not [r for r in seen if "d" in r.url.params]
    assert [r.name for r in ctx.results] == ["dev.example.com", "mail.example.com"]  # type: ignore[attr-defined]
    assert summary.message == "4 CT entries, 5 names (newest 2 added), 0 certificates added"


async def test_ti001_null_fields_are_left_out() -> None:
    sparse = b'[{"id": 9001, "common_name": null, "name_value": "www.example.com", "issuer_name": null,'
    sparse += b' "serial_number": null, "not_before": null, "not_after": null, "entry_timestamp": null}]'
    answer = httpx.Response(200, content=sparse)
    ctx = ctx_with(crtsh(answers={"example.com": answer, "%.example.com": answer}))
    await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    _, listed = [e for e in ctx.emits if e["schema"] == "HdCertificate"]
    assert set(listed["props"]) == {"sha256", "sans", "ctLogIds"}  # type: ignore[arg-type]


async def test_ti001_downloads_stop_at_the_time_budget() -> None:
    seen: list[httpx.Request] = []
    config = {**ADAPTER.meta.config, "download_budget_s": 0}
    ctx = FakeContext(ADAPTER, config=config, http=httpx.AsyncClient(transport=crtsh(seen=seen)))
    summary = await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    assert not [r for r in seen if "d" in r.url.params]
    assert summary.message.endswith("0 certificates added (time budget reached after 0 of 4 downloads)")
    assert len([e for e in ctx.emits if e["schema"] == "HdDomain"]) == 5  # the run still succeeds


async def test_ti001_no_entries_still_records_the_domain() -> None:
    empty = httpx.Response(200, content=b"[]")
    ctx = ctx_with(crtsh(answers={"example.com": empty, "%.example.com": empty}))
    summary = await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    assert summary.results == 0 and len(ctx.captures) == 2
    assert [e["schema"] for e in ctx.emits] == ["HdDomain"]


@pytest.mark.parametrize(
    ("response", "error"),
    [
        (httpx.Response(503), SourceUnavailable),
        (
            httpx.Response(200, content=(FIXTURES / "2026-10-12_crtsh_error.html").read_bytes()),
            SourceUnavailable,
        ),
        (httpx.Response(429, headers={"Retry-After": "30"}), RateLimited),
    ],
)
async def test_ti001_query_failures_are_typed(response: httpx.Response, error: type[Exception]) -> None:
    ctx = ctx_with(crtsh(answers={"example.com": response}))
    with pytest.raises(error) as info:
        await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    if isinstance(info.value, RateLimited):
        assert info.value.retry_after == 30


async def test_ti001_timeouts_and_connection_errors() -> None:
    def slow(request: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout("slow", request=request)

    with pytest.raises(Timeout):
        await ADAPTER.run(ctx_with(httpx.MockTransport(slow)), CrtShInput(domain="example.com"))

    def down(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused", request=request)

    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(ctx_with(httpx.MockTransport(down)), CrtShInput(domain="example.com"))


async def test_ti001_every_certificate_download_failing_is_unavailable_but_keeps_the_domains() -> None:
    ctx = ctx_with(crtsh(certs={d: httpx.Response(502) for d in ("9001", "9002", "9003", "8001")}))
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    assert len([e for e in ctx.emits if e["schema"] == "HdDomain"]) == 5  # partial output is kept


async def test_core005_cancelled_run_stops_cleanly() -> None:
    ctx = ctx_with(crtsh())
    ctx.cancelled.set()
    await ADAPTER.run(ctx, CrtShInput(domain="example.com"))
    assert ctx.results == [] and ctx.captures == [] and ctx.emits == []


# ---- canary (08 §5) ----


@pytest.mark.live
async def test_canary() -> None:
    """example.com has years of CT history; at least one certificate and www should come back."""
    async with httpx.AsyncClient(timeout=180) as client:
        ctx = FakeContext(ADAPTER, http=client)
        summary = await ADAPTER.run(
            ctx, CrtShInput(domain="example.com", max_certificates=1, max_subdomains=50)
        )
    names = {r.name for r in ctx.results if isinstance(r, CtSubdomain)}
    assert "www.example.com" in names or "example.com" in names
    certs = [r for r in ctx.results if isinstance(r, CtCertificate)]
    assert len(certs) == 1 and len(certs[0].sha256) == 64
    assert summary.evidence == 3
