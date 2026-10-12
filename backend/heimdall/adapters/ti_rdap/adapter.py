"""ti_rdap (M4, TI-001): a domain's registration data over RDAP, into the graph.

The domain one label below its ICANN suffix is looked up (private suffixes are ignored, so
`app.herokuapp.com` asks about `herokuapp.com` and `github.io` about itself), at the RDAP service
the IANA bootstrap file names for its TLD (RFC 9224). The bootstrap file is fetched through
`ctx.http` like everything else and kept per worker process for `bootstrap_ttl_s`. When the
registry's record links to the registrar's own record (thin registries such as .com do), that is
asked as well, since registrant details live there. Each answer is captured as evidence and cited by
the statements taken from it.

Emits the `HdDomain` (registrar, created/expires/changed dates, name servers) and, when a record
names a registrant that isn't redacted, an `Organization` (or `LegalEntity` without an organisation
name) with an `UnknownLink` of role "registrant" to the domain. The registrant is emitted once per
run, from the registrar's answer when it names one, else the registry's. One with an email address
merges with the same person or organisation already in the case (03 §5); one without becomes a new
entity on each run, which entity resolution suggests merging when name and country match.

A TLD without an RDAP service, or a domain the registry doesn't know (404), ends the run with nothing
emitted. A registrar that can't be reached only costs its own details.
"""

from __future__ import annotations

import json
import time
from typing import Any
from urllib.parse import urljoin

import httpx
from pydantic import BaseModel, Field, field_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.ti_rdap.parse import (
    RdapDomain,
    base_urls,
    bootstrap_services,
    domain_url,
    parse_domain,
)
from heimdall.core.egress import check_public_url
from heimdall.core.errors import (
    AdapterError,
    Blocked,
    InvalidInput,
    ParseError,
    RateLimited,
    SourceUnavailable,
    Timeout,
)
from heimdall.evidence.types import EvidenceRef
from heimdall.graph import normalize as n

ACCEPT = "application/rdap+json, application/json;q=0.9"
MAX_REDIRECTS = 3

# Bootstrap URL → (fetched at, monotonic seconds; TLD → base URLs). Per worker process.
_bootstrap: dict[str, tuple[float, dict[str, list[str]]]] = {}


class RdapInput(BaseModel):
    domain: str = Field(title="Domain", max_length=253)

    @field_validator("domain")
    @classmethod
    def _normalise(cls, value: str) -> str:
        try:
            return n.domain(value)
        except n.NormalizationError as exc:
            raise ValueError(str(exc)) from exc


def _flag(value: Any) -> bool:
    return value if isinstance(value, bool) else str(value).strip().lower() in ("1", "true", "yes", "on")


def _retry_after(resp: httpx.Response) -> float | None:
    try:
        return float(resp.headers["retry-after"])
    except (KeyError, ValueError):
        return None


class TiRdap(Adapter):
    meta = load_meta(__file__)
    Input = RdapInput
    Result = RdapDomain

    async def run(self, ctx: RunContext, inp: RdapInput) -> RunSummary:
        name = n.icann_registered_domain(inp.domain)  # what the registry has a record of
        if name is None:
            raise InvalidInput(f"{inp.domain} is a public suffix, not a registered domain")
        bases = base_urls(await self._services(ctx), name)
        if not bases:
            return RunSummary(message=f"no RDAP service for .{name.rsplit('.', 1)[-1]}")

        url = domain_url(bases[0], name)
        fetched = await self._get(ctx, url)
        if fetched is None:
            return RunSummary(message=f"{name} is not registered (the registry answered 404)")
        registry, registry_ref = await self._take(ctx, name, *fetched)
        domain_id = await _emit_domain(ctx, name, registry, registry_ref)
        holder = (registry, registry_ref)
        results, message = 1, f"{name}: registered {(registry.registered_at or '?')[:10]}"

        if (
            registry.registrar_url
            and _flag(ctx.config.get("follow_registrar", True))
            and not ctx.cancelled.is_set()
        ):
            try:
                fetched = await self._get(ctx, registry.registrar_url)
                if fetched is not None:
                    registrar, ref = await self._take(ctx, name, *fetched)
                    await _emit_domain(ctx, name, registrar, ref)
                    results += 1
                    if registrar.registrant is not None:  # the registrar knows its customer best
                        holder = (registrar, ref)
            except AdapterError as exc:  # the registry's record stands on its own
                ctx.log.warning("rdap.registrar_failed", error=type(exc).__name__, detail=str(exc)[:200])
                message += "; the registrar's record could not be read"
        await _emit_registrant(ctx, domain_id, *holder)
        return RunSummary(message=message, results=results, evidence=results)

    async def _take(self, ctx: RunContext, name: str, url: str, raw: bytes) -> tuple[RdapDomain, EvidenceRef]:
        """Capture an answer, then parse it: what the statements rely on is stored even if it
        turns out not to parse."""
        ref = await ctx.capture(raw, mime="application/json", source_url=url)
        try:
            record = parse_domain(json.loads(raw), url)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise ParseError(f"RDAP answer is not JSON: {exc}") from exc
        if record.ldh_name != name:
            raise ParseError(f"RDAP answer is for {record.ldh_name}, not {name}")
        await ctx.result(record)
        return record, ref

    async def _services(self, ctx: RunContext) -> dict[str, list[str]]:
        url = str(ctx.config["bootstrap_url"])
        cached = _bootstrap.get(url)
        if cached is not None and time.monotonic() - cached[0] < float(ctx.config["bootstrap_ttl_s"]):
            return cached[1]
        fetched = await self._get(ctx, url)
        if fetched is None:
            raise SourceUnavailable("RDAP bootstrap file: HTTP 404")
        try:
            services = bootstrap_services(json.loads(fetched[1]))
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise ParseError(f"RDAP bootstrap file is not JSON: {exc}") from exc
        _bootstrap[url] = (time.monotonic(), services)
        return services

    async def _get(self, ctx: RunContext, url: str) -> tuple[str, bytes] | None:
        """(final URL, body) of a 200, or None for a 404. Redirects are followed by hand, so every
        hop is checked against internal hosts and must stay on HTTPS (06 §8); registrar links come
        from third parties. Bodies over `max_bytes` are refused."""
        max_bytes = int(ctx.config["max_bytes"])
        for hop in range(MAX_REDIRECTS + 1):
            check_public_url(url)
            if hop and not url.startswith("https://"):
                raise ParseError(f"RDAP {_host(url)}: redirected off HTTPS")
            try:
                async with ctx.http.stream(
                    "GET", url, headers={"Accept": ACCEPT}, follow_redirects=False, timeout=20
                ) as resp:
                    if resp.is_redirect and "location" in resp.headers:
                        url = urljoin(url, resp.headers["location"])
                        continue
                    if resp.status_code == 404:
                        return None
                    if resp.status_code == 429:
                        raise RateLimited(f"RDAP {_host(url)}: HTTP 429", retry_after=_retry_after(resp))
                    if resp.status_code == 403:
                        raise Blocked(f"RDAP {_host(url)}: HTTP 403")
                    if resp.status_code >= 500:
                        raise SourceUnavailable(f"RDAP {_host(url)}: HTTP {resp.status_code}")
                    if resp.status_code != 200:
                        raise ParseError(f"RDAP {_host(url)}: HTTP {resp.status_code}")
                    body = bytearray()
                    async for chunk in resp.aiter_bytes():
                        body += chunk
                        if len(body) > max_bytes:
                            raise ParseError(f"RDAP {_host(url)}: answer bigger than {max_bytes} bytes")
                    return url, bytes(body)
            except httpx.TimeoutException as exc:
                raise Timeout(f"RDAP {_host(url)} timed out") from exc
            except httpx.HTTPError as exc:
                raise SourceUnavailable(f"RDAP {_host(url)}: {type(exc).__name__}") from exc
        raise SourceUnavailable(f"RDAP {_host(url)}: too many redirects")


def _host(url: str) -> str:
    return httpx.URL(url).host


async def _emit_domain(ctx: RunContext, name: str, record: RdapDomain, ref: EvidenceRef) -> str:
    props: dict[str, str | list[str]] = {"name": name}
    if registrable := n.registrable_domain(name):  # None under a private suffix (github.io)
        props["registrableDomain"] = registrable
    for prop, value in (
        ("registrar", record.registrar),
        ("createdAt", record.registered_at),
        ("expiresAt", record.expires_at),
        ("modifiedAt", record.changed_at),
    ):
        if value:
            props[prop] = value
    if record.nameservers:
        props["nameservers"] = record.nameservers
    return await ctx.emit_entity("HdDomain", props, evidence=ref)


async def _emit_registrant(ctx: RunContext, domain_id: str, record: RdapDomain, ref: EvidenceRef) -> None:
    """Once per run, from one answer. The link is keyed on (holder, domain, role), so a holder
    that resolves to the same entity (same email) keeps one link across runs."""
    registrant = record.registrant
    if registrant is None or not registrant.known:
        return
    schema = "Organization" if registrant.org else "LegalEntity"
    holder: dict[str, str] = {"name": registrant.org or registrant.name or ""}
    if registrant.email:
        holder["email"] = registrant.email
    if registrant.country:
        holder["country"] = registrant.country
    holder_id = await ctx.emit_entity(schema, holder, evidence=ref, on_invalid=_skip(ctx))
    await ctx.emit_entity(
        "UnknownLink", {"subject": holder_id, "object": domain_id, "role": "registrant"}, evidence=ref
    )


def _skip(ctx: RunContext) -> Any:
    def report(message: str) -> None:
        ctx.log.info("rdap.value_skipped", reason=message)

    return report
