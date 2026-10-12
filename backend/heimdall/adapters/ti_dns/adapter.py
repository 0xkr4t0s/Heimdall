"""ti_dns (M4, TI-001): a domain's DNS records, into the graph.

Each record type is one DNS-over-HTTPS query (RFC 8484, wire format by POST) to the configured
resolver, sent through `ctx.http`, so it leaves through the run's egress route and takes a rate-limit
token like any other request; nothing resolves through the worker's own resolver (ADR-0025). The
questions and answers of a run are captured as one JSON document (raw wire bytes plus their text
form), which every emitted statement cites.

Emits `HdDomain` (with `nameservers` from its NS records), an `HdDnsRecord` per record, and for
A/AAAA records an `HdIpAddress` with an `HdResolvesTo` from the domain. At the end of a CNAME chain
the addresses belong to the chain's last name, which gets its own `HdDomain`; the queried domain
resolves to them as well.

One record type that fails (resolver error, SERVFAIL) doesn't discard the others; the run fails only
when none could be asked. NXDOMAIN ends the run early with nothing emitted but the evidence.
"""

from __future__ import annotations

import base64

import httpx
from pydantic import BaseModel, Field, field_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.ti_dns.parse import (
    ADDRESS_TYPES,
    DEFAULT_RRTYPES,
    DnsAnswer,
    DnsRecord,
    RRType,
    make_query,
    message_text,
    parse_answer,
)
from heimdall.core.canonical import canonical_json
from heimdall.core.errors import (
    AdapterError,
    NotConfigured,
    ParseError,
    RateLimited,
    SourceUnavailable,
    Timeout,
)
from heimdall.core.timeutil import utcnow
from heimdall.evidence.types import EvidenceRef
from heimdall.graph import normalize as n

DNS_MESSAGE = "application/dns-message"
# Failures of one record type that leave the others worth asking.
_PER_TYPE = (RateLimited, SourceUnavailable, Timeout, ParseError)


class DnsInput(BaseModel):
    domain: str = Field(title="Domain", max_length=253)
    rrtypes: list[RRType] = Field(
        default_factory=lambda: list(DEFAULT_RRTYPES), min_length=1, title="Record types"
    )

    @field_validator("domain")
    @classmethod
    def _normalise(cls, value: str) -> str:
        try:
            return n.domain(value)
        except n.NormalizationError as exc:
            raise ValueError(str(exc)) from exc


def _retry_after(resp: httpx.Response) -> float | None:
    try:
        return float(resp.headers["retry-after"])
    except (KeyError, ValueError):
        return None


class TiDns(Adapter):
    meta = load_meta(__file__)
    Input = DnsInput
    Result = DnsRecord

    async def run(self, ctx: RunContext, inp: DnsInput) -> RunSummary:
        resolver = str(ctx.config["resolver_url"])
        rrtypes = list(dict.fromkeys(inp.rrtypes))
        answers: list[DnsAnswer] = []
        exchanges: list[dict[str, str]] = []
        failed: list[tuple[str, AdapterError]] = []
        for i, rrtype in enumerate(rrtypes):
            if ctx.cancelled.is_set():
                break
            query = make_query(inp.domain, rrtype)
            asked_at = utcnow().isoformat()
            try:
                wire = await self._ask(ctx, resolver, query)
                answer = parse_answer(query, wire)
            except _PER_TYPE as exc:
                failed.append((rrtype, exc))
                ctx.log.warning("dns.query_failed", rrtype=rrtype, error=type(exc).__name__)
                continue
            answers.append(answer)
            exchanges.append(
                {
                    "rrtype": rrtype,
                    "asked_at": asked_at,
                    "rcode": answer.rcode,
                    "query_b64": base64.b64encode(query).decode(),
                    "answer_b64": base64.b64encode(wire).decode(),
                    "answer_text": message_text(wire),
                }
            )
            await ctx.progress(100 * (i + 1) / len(rrtypes), f"{rrtype}: {answer.rcode}")
            if answer.rcode == "NXDOMAIN":
                break
        if not answers:
            if failed:
                raise failed[0][1]
            return RunSummary(message="cancelled before any query")

        bundle = {"domain": inp.domain, "resolver": resolver, "exchanges": exchanges}
        ref = await ctx.capture(canonical_json(bundle).encode(), mime="application/json", source_url=resolver)
        if any(a.rcode == "NXDOMAIN" for a in answers):
            return RunSummary(message=f"{inp.domain} does not exist (NXDOMAIN)", evidence=1)

        records = [r for a in answers if a.rcode == "NOERROR" for r in a.records]
        if any(a.rcode == "NOERROR" for a in answers):  # SERVFAIL alone says nothing about the domain
            await self._emit(ctx, inp.domain, records, ref)
        message = f"{len(records)} records for {inp.domain}"
        not_answered = [t for t, _ in failed] + [
            a.rrtype for a in answers if a.rcode not in ("NOERROR", "NXDOMAIN")
        ]
        if not_answered:
            message += f"; no answer for {', '.join(not_answered)}"
        return RunSummary(message=message, results=len(records), evidence=1)

    async def _ask(self, ctx: RunContext, resolver: str, query: bytes) -> bytes:
        headers = {"Content-Type": DNS_MESSAGE, "Accept": DNS_MESSAGE}
        try:
            resp = await ctx.http.post(resolver, content=query, headers=headers, timeout=15)
        except httpx.TimeoutException as exc:
            raise Timeout("DNS resolver timed out") from exc
        except httpx.HTTPError as exc:
            raise SourceUnavailable(f"DNS resolver: {type(exc).__name__}") from exc
        if resp.status_code == 429:
            raise RateLimited("DNS resolver: HTTP 429", retry_after=_retry_after(resp))
        if resp.status_code >= 500:
            raise SourceUnavailable(f"DNS resolver: HTTP {resp.status_code}")
        if resp.status_code != 200:
            raise NotConfigured(f"resolver_url refused the query: HTTP {resp.status_code}")
        return resp.content

    async def _emit(self, ctx: RunContext, domain: str, records: list[DnsRecord], ref: EvidenceRef) -> None:
        nameservers = [r.value for r in records if r.name == domain and r.rrtype == "NS"]
        owners = {domain: await _emit_domain(ctx, domain, ref, nameservers)}
        for record in records:
            await ctx.result(record)
            if record.name not in owners:
                owners[record.name] = await _emit_domain(ctx, record.name, ref, [])
            owner_id = owners[record.name]
            props = {"domain": owner_id, "rrtype": record.rrtype, "value": record.value, "source": "dns"}
            try:
                await ctx.emit_entity("HdDnsRecord", props, evidence=ref)
            except (ParseError, n.NormalizationError) as exc:  # e.g. a null MX ("0 .")
                ctx.log.info("dns.record_skipped", rrtype=record.rrtype, reason=str(exc))
                continue
            if record.rrtype in ADDRESS_TYPES:
                version = 4 if record.rrtype == "A" else 6
                ip_id = await ctx.emit_entity(
                    "HdIpAddress", {"ipAddress": record.value, "version": version}, evidence=ref
                )
                for source_id in dict.fromkeys([owner_id, owners[domain]]):
                    await ctx.emit_entity(
                        "HdResolvesTo", {"domain": source_id, "ipAddress": ip_id}, evidence=ref
                    )


async def _emit_domain(ctx: RunContext, name: str, ref: EvidenceRef, nameservers: list[str]) -> str:
    props: dict[str, str | list[str]] = {"name": name}
    if registrable := n.registrable_domain(name):
        props["registrableDomain"] = registrable
    if nameservers:
        props["nameservers"] = nameservers
    return await ctx.emit_entity("HdDomain", props, evidence=ref)
