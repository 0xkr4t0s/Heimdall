"""ti_dns (M4, TI-001): DNS records over DoH through ctx.http, into the graph."""

from __future__ import annotations

import base64
import json
from pathlib import Path

import dns.message
import dns.rcode
import dns.rdatatype
import httpx
import pytest

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_dns import ADAPTER
from heimdall.adapters.ti_dns.adapter import DnsInput
from heimdall.adapters.ti_dns.parse import DnsRecord, make_query, parse_answer
from heimdall.core.errors import NotConfigured, ParseError, RateLimited, SourceUnavailable

FIXTURES = Path(__file__).with_name("fixtures")
RESOLVER = "https://cloudflare-dns.com/dns-query"


def answer_for(query_wire: bytes) -> bytes:
    """The fixture answering this question, or an empty NOERROR answer when there is none."""
    query = dns.message.from_wire(query_wire)
    question = query.question[0]
    name = question.name.to_text(omit_final_dot=True)
    rrtype = dns.rdatatype.to_text(question.rdtype)
    path = FIXTURES / f"{name}_{rrtype}.txt"
    if not path.exists():
        return dns.message.make_response(query).to_wire()
    answer = dns.message.from_text(path.read_text())
    answer.id = query.id
    return answer.to_wire()


def resolver(seen: list[httpx.Request] | None = None) -> httpx.MockTransport:
    def handler(request: httpx.Request) -> httpx.Response:
        if seen is not None:
            seen.append(request)
        assert str(request.url) == RESOLVER
        assert request.method == "POST"
        assert request.headers["content-type"] == "application/dns-message"
        return httpx.Response(
            200, content=answer_for(request.content), headers={"Content-Type": "application/dns-message"}
        )

    return httpx.MockTransport(handler)


def ctx_with(transport: httpx.MockTransport) -> FakeContext:
    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=transport))


def fixture_answer(name: str, rrtype: str) -> list[DnsRecord]:
    query = make_query(name, rrtype)
    return parse_answer(query, answer_for(query)).records


# ---------- parse ----------


def test_parse_values_take_the_graphs_form() -> None:
    assert [r.value for r in fixture_answer("example.com", "MX")] == [
        "10 mail.example.com",
        "20 mx2.example.net",
    ]
    assert [r.value for r in fixture_answer("example.com", "AAAA")] == ["2001:db8::10"]
    assert [r.value for r in fixture_answer("example.com", "TXT")] == ["v=spf1 include:_spf.example.net -all"]
    assert [r.value for r in fixture_answer("example.com", "SOA")] == [
        "ns.icann.org noc.dns.icann.org 2026101201 7200 3600 1209600 3600"
    ]
    assert [r.value for r in fixture_answer("example.com", "CAA")] == ['0 issue "letsencrypt.org"']
    assert fixture_answer("nomail.example.org", "MX")[0].value == "0 ."  # null MX (RFC 7505)


def test_parse_follows_a_cname_chain() -> None:
    records = fixture_answer("www.example.com", "A")
    assert [(r.name, r.rrtype, r.value, r.ttl) for r in records] == [
        ("www.example.com", "CNAME", "edge.example-cdn.net", 300),
        ("edge.example-cdn.net", "A", "192.0.2.20", 60),
    ]


def test_parse_empty_and_nxdomain_answers() -> None:
    query = make_query("example.com", "CNAME")
    empty = parse_answer(query, answer_for(query))
    assert (empty.rcode, empty.records) == ("NOERROR", [])
    query = make_query("nothing-here.example", "A")
    gone = parse_answer(query, answer_for(query))
    assert (gone.rcode, gone.records) == ("NXDOMAIN", [])


def test_parse_refuses_garbage_and_answers_to_another_question() -> None:
    query = make_query("example.com", "A")
    with pytest.raises(ParseError, match="not a DNS message"):
        parse_answer(query, b"<html>hello</html>")
    with pytest.raises(ParseError, match="does not match"):
        parse_answer(query, answer_for(make_query("example.com", "MX")))


def test_input_is_normalised_and_rejects_non_domains() -> None:
    assert DnsInput(domain="Example.COM.").domain == "example.com"
    assert DnsInput(domain="bücher.example").domain == "xn--bcher-kva.example"
    with pytest.raises(ValueError, match="not a domain"):
        DnsInput(domain="not a domain")
    with pytest.raises(ValueError, match="rrtypes"):
        DnsInput(domain="example.com", rrtypes=["ANY"])  # pyright: ignore[reportArgumentType]


# ---------- contract ----------


async def test_ti001_records_reach_the_graph_with_the_answers_as_evidence() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(resolver(seen))
    summary = await ADAPTER.run(ctx, DnsInput(domain="example.com"))

    assert len(seen) == 8  # one DoH query per record type, all through ctx.http
    assert summary.results == 10
    assert summary.message == "10 records for example.com"
    assert all(isinstance(r, DnsRecord) for r in ctx.results)

    [capture] = ctx.captures
    assert capture["mime"] == "application/json" and capture["source_url"] == RESOLVER
    bundle = json.loads(ctx.blobs[capture["sha256"]])
    assert [e["rrtype"] for e in bundle["exchanges"]] == [
        "A",
        "AAAA",
        "CNAME",
        "MX",
        "NS",
        "TXT",
        "SOA",
        "CAA",
    ]
    first = bundle["exchanges"][0]
    assert parse_answer(base64.b64decode(first["query_b64"]), base64.b64decode(first["answer_b64"])).records
    assert "192.0.2.10" in first["answer_text"]
    assert all(e["evidence"] is not None and e["evidence"].sha256 == capture["sha256"] for e in ctx.emits)

    by_schema: dict[str, list[dict[str, list[str]]]] = {}
    for entity in ctx.entities.values():
        by_schema.setdefault(entity.schema, []).append(entity.props)
    [domain] = by_schema["HdDomain"]
    assert domain["name"] == ["example.com"]
    assert domain["registrableDomain"] == ["example.com"]
    assert domain["nameservers"] == ["a.iana-servers.net", "b.iana-servers.net"]
    assert len(by_schema["HdDnsRecord"]) == 10
    assert sorted(ip["ipAddress"][0] for ip in by_schema["HdIpAddress"]) == [
        "192.0.2.10",
        "192.0.2.11",
        "2001:db8::10",
    ]
    assert len(by_schema["HdResolvesTo"]) == 3


async def test_ti001_a_cname_chain_resolves_both_names() -> None:
    ctx = ctx_with(resolver())
    await ADAPTER.run(ctx, DnsInput(domain="www.example.com", rrtypes=["A"]))
    await ADAPTER.run(ctx, DnsInput(domain="www.example.com", rrtypes=["A"]))  # a rerun adds no links
    domains = {e.props["name"][0]: e.id for e in ctx.entities.values() if e.schema == "HdDomain"}
    assert set(domains) == {"www.example.com", "edge.example-cdn.net"}
    [ip] = [e for e in ctx.entities.values() if e.schema == "HdIpAddress"]
    resolves = {e.props["domain"][0] for e in ctx.entities.values() if e.schema == "HdResolvesTo"}
    assert resolves == set(domains.values())
    assert all(e.props["ipAddress"] == [ip.id] for e in ctx.entities.values() if e.schema == "HdResolvesTo")


async def test_a_cname_returned_for_every_type_is_one_record() -> None:
    ctx = ctx_with(resolver())
    summary = await ADAPTER.run(ctx, DnsInput(domain="www.example.com", rrtypes=["A", "MX"]))
    assert summary.results == 2  # the CNAME once, the A record of its target
    assert len([e for e in ctx.entities.values() if e.schema == "HdDnsRecord"]) == 2


async def test_a_dangling_cname_is_kept_not_called_nonexistent() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(resolver(seen))
    summary = await ADAPTER.run(ctx, DnsInput(domain="old.example.com"))
    assert len(seen) == 1  # NXDOMAIN at the end of the chain; other types would say the same
    assert summary.results == 1
    assert (
        summary.message
        == "1 records for old.example.com; dangling CNAME, gone-app.example-cloud.net does not exist"
    )
    [record] = [e for e in ctx.entities.values() if e.schema == "HdDnsRecord"]
    assert record.props["rrtype"] == ["CNAME"] and record.props["value"] == ["gone-app.example-cloud.net"]


async def test_a_null_mx_is_a_result_but_not_a_record() -> None:
    ctx = ctx_with(resolver())
    summary = await ADAPTER.run(ctx, DnsInput(domain="nomail.example.org", rrtypes=["MX"]))
    assert summary.results == 1
    assert not [e for e in ctx.entities.values() if e.schema == "HdDnsRecord"]
    assert ctx.log.lines[-1][1] == "dns.record_skipped"


async def test_nxdomain_stops_the_run_and_emits_nothing() -> None:
    seen: list[httpx.Request] = []
    ctx = ctx_with(resolver(seen))
    summary = await ADAPTER.run(ctx, DnsInput(domain="nothing-here.example"))
    assert len(seen) == 1
    assert summary.message == "nothing-here.example does not exist (NXDOMAIN)"
    assert len(ctx.captures) == 1 and not ctx.entities


async def test_one_failed_type_keeps_the_others() -> None:
    inner = resolver()

    def handler(request: httpx.Request) -> httpx.Response:
        if dns.message.from_wire(request.content).question[0].rdtype == dns.rdatatype.MX:
            return httpx.Response(503)
        if dns.message.from_wire(request.content).question[0].rdtype == dns.rdatatype.TXT:
            failed = dns.message.make_response(dns.message.from_wire(request.content))
            failed.set_rcode(dns.rcode.SERVFAIL)
            return httpx.Response(200, content=failed.to_wire())
        return inner.handle_request(request)

    ctx = ctx_with(httpx.MockTransport(handler))
    summary = await ADAPTER.run(ctx, DnsInput(domain="example.com", rrtypes=["A", "MX", "TXT"]))
    assert summary.results == 2
    assert summary.message == "2 records for example.com; no answer for MX, TXT"


async def test_a_429_mid_run_stops_asking() -> None:
    inner = resolver()
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        rrtype = dns.rdatatype.to_text(dns.message.from_wire(request.content).question[0].rdtype)
        seen.append(rrtype)
        if rrtype == "MX":
            return httpx.Response(429, headers={"Retry-After": "10"})
        return inner.handle_request(request)

    ctx = ctx_with(httpx.MockTransport(handler))
    summary = await ADAPTER.run(ctx, DnsInput(domain="example.com", rrtypes=["A", "MX", "NS", "TXT"]))
    assert seen == ["A", "MX"]
    assert summary.results == 2
    assert summary.message == "2 records for example.com; rate limited, not asked: MX, NS, TXT"


async def test_a_redirecting_resolver_is_not_followed() -> None:
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append(str(request.url))
        return httpx.Response(307, headers={"Location": "http://redis:6379/"})

    with pytest.raises(NotConfigured, match="redirects"):
        await ADAPTER.run(
            ctx_with(httpx.MockTransport(handler)), DnsInput(domain="example.com", rrtypes=["A"])
        )
    assert seen == [RESOLVER]


async def test_resolver_errors_are_typed() -> None:
    def status(code: int) -> FakeContext:
        return ctx_with(httpx.MockTransport(lambda _r: httpx.Response(code, headers={"Retry-After": "30"})))

    with pytest.raises(RateLimited) as limited:
        await ADAPTER.run(status(429), DnsInput(domain="example.com", rrtypes=["A"]))
    assert limited.value.retry_after == 30
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(status(502), DnsInput(domain="example.com", rrtypes=["A"]))
    with pytest.raises(NotConfigured):
        await ADAPTER.run(status(415), DnsInput(domain="example.com", rrtypes=["A"]))

    def down(_request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("route down")

    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(ctx_with(httpx.MockTransport(down)), DnsInput(domain="example.com"))


def test_pivots_from_a_domain() -> None:
    assert ADAPTER.meta.pivot == {"HdDomain": "domain"}
    assert ADAPTER.Input.model_validate({"domain": "example.com"})


# ---------- canary ----------


@pytest.mark.live
async def test_canary_live_resolver() -> None:
    async with httpx.AsyncClient(timeout=20) as client:
        ctx = FakeContext(ADAPTER, http=client)
        summary = await ADAPTER.run(ctx, DnsInput(domain="example.com", rrtypes=["A", "NS"]))
    assert summary.results >= 2
    assert any(isinstance(r, DnsRecord) and r.rrtype == "NS" for r in ctx.results)
