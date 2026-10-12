"""ti_rdap (M4, TI-001): registration data over RDAP, found through the IANA bootstrap."""

from __future__ import annotations

import json
from collections.abc import Callable, Iterator
from pathlib import Path

import httpx
import pytest

from heimdall.adapters.testing import FakeContext
from heimdall.adapters.ti_rdap import ADAPTER
from heimdall.adapters.ti_rdap import adapter as rdap_adapter
from heimdall.adapters.ti_rdap.adapter import RdapInput
from heimdall.adapters.ti_rdap.parse import RdapDomain, base_urls, bootstrap_services, parse_domain
from heimdall.core.errors import Blocked, InvalidInput, ParseError, RateLimited, SourceUnavailable

FIXTURES = Path(__file__).with_name("fixtures")
BOOTSTRAP = "https://data.iana.org/rdap/dns.json"
REGISTRY = "https://rdap.verisign.com/com/v1/domain/example.com"
REGISTRAR = "https://rdap.registrar.example/domain/EXAMPLE.COM"


def fixture(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


def load(name: str) -> object:
    return json.loads(fixture(name))


@pytest.fixture(autouse=True)
def fresh_bootstrap() -> Iterator[None]:
    rdap_adapter._bootstrap.clear()  # pyright: ignore[reportPrivateUsage]
    yield
    rdap_adapter._bootstrap.clear()  # pyright: ignore[reportPrivateUsage]


Routes = dict[str, httpx.Response | Callable[[httpx.Request], httpx.Response]]


def ctx_with(routes: Routes, seen: list[str] | None = None, **kw: object) -> FakeContext:
    def handler(request: httpx.Request) -> httpx.Response:
        url = str(request.url)
        if seen is not None:
            seen.append(url)
        answer = routes.get(url)
        if answer is None:
            return httpx.Response(404, content=fixture("not_found.json"))
        return answer(request) if callable(answer) else answer

    return FakeContext(ADAPTER, http=httpx.AsyncClient(transport=httpx.MockTransport(handler)), **kw)  # pyright: ignore[reportArgumentType]


def ok(name: str) -> httpx.Response:
    return httpx.Response(200, content=fixture(name), headers={"Content-Type": "application/rdap+json"})


def default_routes() -> Routes:
    return {
        BOOTSTRAP: ok("bootstrap.json"),
        REGISTRY: ok("registry_example.com.json"),
        REGISTRAR: ok("registrar_example.com.json"),
    }


# ---------- parse ----------


def test_bootstrap_picks_the_longest_suffix_and_https_first() -> None:
    services = bootstrap_services(load("bootstrap.json"))
    assert base_urls(services, "www.example.com") == ["https://rdap.verisign.com/com/v1/"]
    assert base_urls(services, "example.org")[0] == "https://rdap.publicinterestregistry.org/rdap/"
    assert base_urls(services, "example.de") == []
    with pytest.raises(ParseError):
        bootstrap_services({"services": "nope"})


def test_parse_a_thin_registry_record() -> None:
    record = parse_domain(load("registry_example.com.json"), REGISTRY)
    assert record.ldh_name == "example.com"
    assert record.registered_at == "1995-08-14T04:00:00Z"
    assert record.expires_at == "2027-08-13T04:00:00Z"
    assert record.changed_at == "2026-08-14T07:01:34Z"
    assert record.nameservers == ["a.iana-servers.net", "b.iana-servers.net"]
    assert record.dnssec is True
    assert (record.registrar, record.registrar_iana_id) == ("Example Registrar, Inc.", "9999")
    assert record.abuse_email == "abuse@registrar.example"
    assert record.registrant is None
    assert record.registrar_url == REGISTRAR
    assert "client transfer prohibited" in record.status


def test_parse_a_registrant_and_leave_out_redactions() -> None:
    record = parse_domain(load("registrar_example.com.json"), REGISTRAR)
    assert record.registrant is not None
    assert record.registrant.org == "Example Holdings Ltd"
    assert record.registrant.email == "hostmaster@example.com"
    assert record.registrant.country == "GB"
    assert record.registrar_url is None  # only a self link

    redacted = parse_domain(load("registry_redacted.example.org.json"), "https://rdap.example/x")
    assert redacted.registrant is None  # every value is a placeholder; the URL isn't an email


def test_parse_refuses_errors_and_other_objects() -> None:
    with pytest.raises(ParseError):
        parse_domain(load("not_found.json"), REGISTRY)
    with pytest.raises(ParseError):
        parse_domain({"objectClassName": "domain"}, REGISTRY)


# ---------- contract ----------


async def test_ti001_registration_reaches_the_graph_from_registry_and_registrar() -> None:
    seen: list[str] = []
    ctx = ctx_with(default_routes(), seen)
    summary = await ADAPTER.run(ctx, RdapInput(domain="WWW.Example.com"))

    assert seen == [BOOTSTRAP, REGISTRY, REGISTRAR]  # the registrable domain, not the host
    assert summary.results == 2 and summary.evidence == 2
    assert summary.message == "example.com: registered 1995-08-14"
    assert [c["source_url"] for c in ctx.captures] == [REGISTRY, REGISTRAR]
    assert all(isinstance(r, RdapDomain) for r in ctx.results)

    [domain] = [e for e in ctx.entities.values() if e.schema == "HdDomain"]
    assert domain.props["name"] == ["example.com"]
    assert domain.props["registrar"] == ["Example Registrar, Inc."]
    assert domain.props["nameservers"] == ["a.iana-servers.net", "b.iana-servers.net"]
    assert domain.props["createdAt"][0].startswith("1995-08-14")
    assert domain.props["expiresAt"][0].startswith("2027-08-13")

    [holder] = [e for e in ctx.entities.values() if e.schema == "Organization"]
    assert holder.props["name"] == ["Example Holdings Ltd"]
    assert holder.props["email"] == ["hostmaster@example.com"]
    assert holder.props["country"] == ["gb"]
    [link] = [e for e in ctx.entities.values() if e.schema == "UnknownLink"]
    assert link.props == {"subject": [holder.id], "object": [domain.id], "role": ["registrant"]}

    registry_sha, registrar_sha = (c["sha256"] for c in ctx.captures)
    by_schema = {(e["schema"], e["evidence"].sha256) for e in ctx.emits}
    assert ("HdDomain", registry_sha) in by_schema and ("HdDomain", registrar_sha) in by_schema
    assert ("Organization", registrar_sha) in by_schema  # the registrant cites the registrar's answer


async def test_the_bootstrap_file_is_kept_between_runs() -> None:
    seen: list[str] = []
    routes = default_routes()
    await ADAPTER.run(ctx_with(routes, seen), RdapInput(domain="example.com"))
    await ADAPTER.run(ctx_with(routes, seen), RdapInput(domain="example.com"))
    assert seen.count(BOOTSTRAP) == 1


async def test_registrar_failure_keeps_the_registry_record() -> None:
    routes = default_routes()
    routes[REGISTRAR] = httpx.Response(503)
    ctx = ctx_with(routes)
    summary = await ADAPTER.run(ctx, RdapInput(domain="example.com"))
    assert summary.results == 1
    assert summary.message.endswith("the registrar's record could not be read")
    assert not [e for e in ctx.entities.values() if e.schema == "Organization"]


async def test_registrar_can_be_switched_off() -> None:
    seen: list[str] = []
    config = {**ADAPTER.meta.config, "follow_registrar": "false"}  # as an env override arrives
    await ADAPTER.run(ctx_with(default_routes(), seen, config=config), RdapInput(domain="example.com"))
    assert REGISTRAR not in seen


async def test_redirects_are_followed_but_never_to_internal_hosts() -> None:
    routes = default_routes()
    routes[REGISTRY] = httpx.Response(302, headers={"Location": "/com/v1/domain/EXAMPLE.COM"})
    routes["https://rdap.verisign.com/com/v1/domain/EXAMPLE.COM"] = ok("registry_example.com.json")
    routes[REGISTRAR] = httpx.Response(302, headers={"Location": "http://redis:6379/"})
    seen: list[str] = []
    ctx = ctx_with(routes, seen)
    summary = await ADAPTER.run(ctx, RdapInput(domain="example.com"))
    assert summary.results == 1
    assert not any("redis" in url for url in seen)


async def test_unknown_domains_and_tlds_end_quietly() -> None:
    ctx = ctx_with({BOOTSTRAP: ok("bootstrap.json")})
    summary = await ADAPTER.run(ctx, RdapInput(domain="unregistered.com"))
    assert summary.message == "unregistered.com is not registered (the registry answered 404)"
    assert not ctx.entities and not ctx.captures

    summary = await ADAPTER.run(ctx, RdapInput(domain="example.de"))
    assert summary.message == "no RDAP service for .de"


async def test_an_answer_for_another_domain_is_refused() -> None:
    routes = default_routes()
    routes[REGISTRY] = ok("registry_redacted.example.org.json")
    ctx = ctx_with(routes)
    with pytest.raises(ParseError, match=r"not example\.com"):
        await ADAPTER.run(ctx, RdapInput(domain="example.com"))
    assert len(ctx.captures) == 1 and not ctx.entities  # stored, but nothing stated from it


async def test_private_suffixes_ask_about_the_icann_registered_domain() -> None:
    seen: list[str] = []
    ctx = ctx_with({BOOTSTRAP: ok("bootstrap.json")}, seen)
    summary = await ADAPTER.run(ctx, RdapInput(domain="myapp.herokuapp.com"))
    assert seen[-1] == "https://rdap.verisign.com/com/v1/domain/herokuapp.com"
    assert summary.message == "herokuapp.com is not registered (the registry answered 404)"
    summary = await ADAPTER.run(ctx, RdapInput(domain="user.github.io"))  # a domain, not a suffix
    assert summary.message == "no RDAP service for .io"


async def test_the_registrant_is_emitted_once_per_run() -> None:
    registry = json.loads(fixture("registry_example.com.json"))
    registry["entities"].append(
        {
            "objectClassName": "entity",
            "roles": ["registrant"],
            "vcardArray": ["vcard", [["version", {}, "text", "4.0"], ["org", {}, "text", "Old Holdings"]]],
        }
    )
    routes = default_routes()
    routes[REGISTRY] = httpx.Response(200, content=json.dumps(registry).encode())
    ctx = ctx_with(routes)
    await ADAPTER.run(ctx, RdapInput(domain="example.com"))
    holders = [e for e in ctx.entities.values() if e.schema == "Organization"]
    assert [h.props["name"] for h in holders] == [["Example Holdings Ltd"]]  # the registrar's, once
    [link] = [e for e in ctx.emits if e["schema"] == "UnknownLink"]
    assert link["evidence"].sha256 == ctx.captures[1]["sha256"]


async def test_oversized_answers_and_redirects_off_https_are_refused() -> None:
    routes = default_routes()
    routes[REGISTRAR] = httpx.Response(302, headers={"Location": "http://rdap.registrar.example/domain/x"})
    seen: list[str] = []
    summary = await ADAPTER.run(ctx_with(routes, seen), RdapInput(domain="example.com"))
    assert summary.results == 1 and not any(u.startswith("http://") for u in seen)

    config = {**ADAPTER.meta.config, "max_bytes": "1000"}
    with pytest.raises(ParseError, match="bigger than 1000 bytes"):
        await ADAPTER.run(ctx_with(default_routes(), config=config), RdapInput(domain="example.com"))


async def test_errors_are_typed() -> None:
    def failing(response: httpx.Response) -> FakeContext:
        return ctx_with({BOOTSTRAP: ok("bootstrap.json"), REGISTRY: response})

    with pytest.raises(RateLimited) as limited:
        await ADAPTER.run(
            failing(httpx.Response(429, headers={"Retry-After": "60"})), RdapInput(domain="example.com")
        )
    assert limited.value.retry_after == 60
    with pytest.raises(Blocked):
        await ADAPTER.run(failing(httpx.Response(403)), RdapInput(domain="example.com"))
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(failing(httpx.Response(500)), RdapInput(domain="example.com"))
    with pytest.raises(ParseError):
        await ADAPTER.run(failing(httpx.Response(200, content=b"<html>")), RdapInput(domain="example.com"))
    with pytest.raises(InvalidInput):
        await ADAPTER.run(ctx_with(default_routes()), RdapInput(domain="co.uk"))

    def down(_request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("route down")

    rdap_adapter._bootstrap.clear()  # pyright: ignore[reportPrivateUsage]
    with pytest.raises(SourceUnavailable):
        await ADAPTER.run(ctx_with({BOOTSTRAP: down}), RdapInput(domain="example.com"))


def test_pivots_from_a_domain() -> None:
    assert ADAPTER.meta.pivot == {"HdDomain": "domain"}
    with pytest.raises(ValueError, match="not a domain"):
        RdapInput(domain="not a domain")


# ---------- canary ----------


@pytest.mark.live
async def test_canary_live_rdap() -> None:
    async with httpx.AsyncClient(timeout=20) as client:
        ctx = FakeContext(ADAPTER, http=client)
        summary = await ADAPTER.run(ctx, RdapInput(domain="example.com"))
    assert summary.results >= 1
    record = ctx.results[0]
    assert isinstance(record, RdapDomain)
    assert record.registered_at and record.registered_at.startswith("1995-08-14")
