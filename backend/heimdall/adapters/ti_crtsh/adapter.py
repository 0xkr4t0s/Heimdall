"""ti_crtsh (TI-001): certificate-transparency entries for a domain, and the subdomains they name.

Flow: two JSON queries to crt.sh, one for the domain itself and one for every name under it
(`%.<domain>`), each captured as evidence → the domain and every subdomain the entries name become
`HdDomain`s citing the answer that listed them (newest first, up to `max_subdomains`) → the newest
`max_certificates` certificates are downloaded as PEM, captured, and become `HdCertificate`s keyed by
the SHA-256 of their DER bytes, each joined to the in-scope names it covers by `HdUsesCertificate`.
The fingerprint cites the PEM; everything else about a certificate (issuer, names, validity, the links)
comes from crt.sh's JSON and cites that answer. A precertificate (CT poison extension) is captured and
listed but not added to the graph: its fingerprint is not that of the certificate served over TLS.
Downloads stop at `download_budget_s` after the run started, so a large `max_certificates` ends the
run with what it has instead of hitting the run timeout.

crt.sh's JSON carries no fingerprint, which is why certificates are downloaded one by one. It is slow
and often answers 502/503 or an HTML error page under load: those are `SourceUnavailable`, which the
runner retries with backoff. A certificate that can't be downloaded is skipped; the run fails only
when every download failed for a reason worth retrying.
"""

from __future__ import annotations

import time

import httpx
from pydantic import BaseModel, Field, field_validator

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.ti_crtsh.parse import (
    CtCertificate,
    CtEntry,
    der_of,
    fingerprint,
    ftm_time,
    host_name,
    is_precertificate,
    newest,
    parse_entries,
    scoped_names,
    subdomains,
)
from heimdall.core.errors import InvalidInput, ParseError, RateLimited, SourceUnavailable, Timeout
from heimdall.evidence.types import EvidenceRef
from heimdall.graph.normalize import NormalizationError, registrable_domain


class CrtShInput(BaseModel):
    domain: str = Field(min_length=1, max_length=253, title="Domain")
    include_expired: bool = True
    max_certificates: int = Field(default=20, ge=0, le=100, title="Certificates to download")
    max_subdomains: int = Field(default=1000, ge=0, le=10000, title="Subdomains to add to the graph")

    @field_validator("domain")
    @classmethod
    def _domain(cls, value: str) -> str:
        parsed = host_name(value)
        if parsed is None:
            raise ValueError(f"not a domain: {value!r}")
        try:
            registrable = registrable_domain(parsed[0])
        except NormalizationError as exc:
            raise ValueError(str(exc)) from None
        if registrable is None:  # a public suffix ("com", "github.io"): far too broad to ask about
            raise ValueError(f"{parsed[0]} is a public suffix, not a domain")
        return parsed[0]


class _Skip(Exception):
    def __init__(self, reason: str, *, retryable: bool) -> None:
        super().__init__(reason)
        self.retryable = retryable


class CrtSh(Adapter):
    meta = load_meta(__file__)
    Input = CrtShInput
    Result = CtCertificate

    async def run(self, ctx: RunContext, inp: CrtShInput) -> RunSummary:
        started = time.monotonic()
        root = inp.domain
        entries: dict[int, CtEntry] = {}
        cited: dict[int, EvidenceRef] = {}  # crt.sh ID → the answer that listed it first
        answers: list[EvidenceRef] = []
        for query in (root, f"%.{root}"):
            if ctx.cancelled.is_set():
                return RunSummary(message="cancelled", evidence=len(answers))
            params = {"q": query, "output": "json", "deduplicate": "Y"}
            if not inp.include_expired:
                params["exclude"] = "expired"
            raw, url = await self._get(ctx, params, timeout_s=float(ctx.config["query_timeout_s"]))
            ref = await ctx.capture(raw, mime="application/json", source_url=url)
            answers.append(ref)
            try:
                found = parse_entries(raw)
            except ParseError as exc:  # crt.sh's own timeout page; worth another try later
                raise SourceUnavailable(f"crt.sh: {exc.message}") from exc
            for entry in found:
                if entry.id not in entries:
                    entries[entry.id] = entry
                    cited[entry.id] = ref
        await ctx.progress(10, f"{len(entries)} CT entries")

        domain_ids: dict[str, str] = {}

        async def emit_domain(name: str, evidence: EvidenceRef) -> str:
            if name not in domain_ids:
                props = {"name": name, "registrableDomain": registrable_domain(name)}
                domain_ids[name] = await ctx.emit_entity("HdDomain", props, evidence=evidence)
            return domain_ids[name]

        await emit_domain(root, answers[0])
        listed = list(entries.values())
        first_cite = {name: cited[e.id] for e in reversed(listed) for name in scoped_names(e, root)}
        subs = subdomains(listed, root)
        for sub in subs[: inp.max_subdomains]:
            if ctx.cancelled.is_set():
                break
            await emit_domain(sub.name, first_cite[sub.name])
            await ctx.result(sub)

        certs = precerts = retryable = tried = 0
        out_of_time = False
        picked = newest(listed, inp.max_certificates)
        for i, entry in enumerate(picked):
            if ctx.cancelled.is_set():
                break
            if time.monotonic() - started > float(ctx.config["download_budget_s"]):
                out_of_time = True
                break
            tried += 1
            try:
                cert, pem = await self._certificate(ctx, entry)
            except _Skip as exc:
                retryable += exc.retryable
                ctx.log.info("crtsh.cert_skipped", crtsh_id=entry.id, reason=str(exc))
                continue
            await ctx.result(cert)
            if cert.precertificate:
                precerts += 1
                continue
            listing = cited[entry.id]
            cert_id = await ctx.emit_entity("HdCertificate", {"sha256": cert.sha256}, evidence=pem)
            props = {
                "sha256": cert.sha256,
                "serial": cert.serial,
                "issuer": cert.issuer,
                "subject": cert.subject,
                "sans": cert.names,
                "notBefore": ftm_time(cert.not_before),
                "notAfter": ftm_time(cert.not_after),
                "ctLogIds": f"crt.sh:{cert.crtsh_id}",
            }
            listed_props = {k: v for k, v in props.items() if v}  # crt.sh leaves some fields null
            await ctx.emit_entity("HdCertificate", listed_props, evidence=listing)
            for name in scoped_names(entry, root):
                dom_id = await emit_domain(name, listing)
                await ctx.emit_entity(
                    "HdUsesCertificate", {"domain": dom_id, "certificate": cert_id}, evidence=listing
                )
            certs += 1
            await ctx.progress(10 + 90 * (i + 1) / len(picked), f"{certs} of {len(picked)} certificates")
        if tried and certs + precerts == 0 and retryable == tried:
            raise SourceUnavailable(f"none of {tried} certificates could be downloaded from crt.sh")

        shown = min(len(subs), inp.max_subdomains)
        more = f" (newest {shown} added)" if shown < len(subs) else ""
        message = f"{len(entries)} CT entries, {len(subs)} names{more}, {certs} certificates added"
        if precerts:
            message += f", {precerts} precertificates listed only"
        if out_of_time:
            message += f" (time budget reached after {tried} of {len(picked)} downloads)"
        downloaded = certs + precerts
        return RunSummary(message=message, results=shown + downloaded, evidence=len(answers) + downloaded)

    async def _certificate(self, ctx: RunContext, entry: CtEntry) -> tuple[CtCertificate, EvidenceRef]:
        try:
            raw, url = await self._get(
                ctx, {"d": str(entry.id)}, timeout_s=float(ctx.config["cert_timeout_s"])
            )
        except (SourceUnavailable, Timeout) as exc:
            raise _Skip(exc.message, retryable=True) from exc
        except InvalidInput as exc:
            raise _Skip(exc.message, retryable=False) from exc
        try:
            der = der_of(raw)
        except ParseError as exc:
            raise _Skip(exc.message, retryable=False) from exc
        ref = await ctx.capture(raw, mime="application/x-pem-file", source_url=url)
        cert = CtCertificate(
            crtsh_id=entry.id,
            sha256=fingerprint(der),
            serial=entry.serial_number,
            issuer=entry.issuer_name,
            subject=entry.common_name,
            names=entry.identities,
            not_before=entry.not_before,
            not_after=entry.not_after,
            entry_timestamp=entry.entry_timestamp,
            precertificate=is_precertificate(der),
            evidence_sha256=ref.sha256,
        )
        return cert, ref

    async def _get(self, ctx: RunContext, params: dict[str, str], *, timeout_s: float) -> tuple[bytes, str]:
        """One GET to crt.sh (ctx.http takes the rate-limit token); (body, URL). Typed errors otherwise."""
        max_bytes = int(ctx.config["max_json_mb"]) * 1024 * 1024
        try:
            async with ctx.http.stream(
                "GET", str(ctx.config["base_url"]) + "/", params=params, timeout=timeout_s
            ) as resp:
                if resp.status_code == 429:
                    retry_after = resp.headers.get("retry-after", "")
                    raise RateLimited(
                        "crt.sh: HTTP 429", retry_after=float(retry_after) if retry_after.isdigit() else None
                    )
                if resp.status_code >= 500:
                    raise SourceUnavailable(f"crt.sh: HTTP {resp.status_code}")
                if resp.status_code == 404:
                    raise InvalidInput("crt.sh: not found")
                if resp.status_code != 200:
                    raise SourceUnavailable(f"crt.sh: HTTP {resp.status_code}")
                body = bytearray()
                async for chunk in resp.aiter_bytes():
                    body += chunk
                    if len(body) > max_bytes:
                        raise SourceUnavailable(f"crt.sh answer bigger than {max_bytes} bytes")
                return bytes(body), str(resp.url)
        except httpx.TimeoutException as exc:
            raise Timeout(f"crt.sh did not answer within {timeout_s:g}s") from exc
        except httpx.HTTPError as exc:
            raise SourceUnavailable(f"crt.sh: {type(exc).__name__}") from exc
