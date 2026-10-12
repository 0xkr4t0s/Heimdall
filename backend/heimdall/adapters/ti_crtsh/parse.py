"""Pure functions: crt.sh answers → CT entries, subdomains and certificate fingerprints (04 §3 rule 2).

crt.sh's JSON (`/?q=<identity>&output=json`) lists one object per CT entry: `id` (the crt.sh
certificate ID), `issuer_name`, `common_name`, `name_value` (the identities, one per line: SANs and
sometimes e-mail addresses), `serial_number`, `not_before`, `not_after` and `entry_timestamp`, all
times in UTC without a zone. It carries no fingerprint, so the adapter downloads the certificates it
keeps (`/?d=<id>`, PEM) and hashes their DER bytes here.
"""

from __future__ import annotations

import base64
import binascii
import hashlib
import json
import re
from datetime import UTC, datetime
from typing import Any

from pydantic import BaseModel, ValidationError, field_validator

from heimdall.core.errors import ParseError
from heimdall.graph.normalize import NormalizationError, domain

# The CT poison extension (RFC 6962 §3.1, OID 1.3.6.1.4.1.11129.2.4.3), DER-encoded: only a
# precertificate carries it, and its SHA-256 never matches the certificate served over TLS.
CT_POISON = bytes.fromhex("060a2b06010401d679020403")
PEM = re.compile(rb"-----BEGIN CERTIFICATE-----(.+?)-----END CERTIFICATE-----", re.S)


class CtEntry(BaseModel):
    """One CT entry as crt.sh lists it (precertificate or certificate; `deduplicate=Y` keeps one)."""

    id: int
    issuer_name: str | None = None
    common_name: str | None = None
    name_value: str | None = None
    serial_number: str | None = None
    not_before: datetime | None = None
    not_after: datetime | None = None
    entry_timestamp: datetime | None = None

    @field_validator("not_before", "not_after", "entry_timestamp")
    @classmethod
    def _utc_naive(cls, value: datetime | None) -> datetime | None:
        """crt.sh's times are UTC without a zone; a zone, if one ever appears, is folded into UTC."""
        if value is not None and value.tzinfo is not None:
            value = value.astimezone(UTC).replace(tzinfo=None)
        return value

    @property
    def identities(self) -> list[str]:
        """Every identity on the certificate as listed, common name first, without repeats."""
        raw = [self.common_name or "", *(self.name_value or "").splitlines()]
        return list(dict.fromkeys(v.strip() for v in raw if v.strip()))


class CtSubdomain(BaseModel):
    """A name under the queried domain that CT certificates were issued for."""

    name: str  # normalised (03 §3), without a wildcard label
    wildcard: bool  # some certificate covers `*.<name>`
    certificates: int  # CT entries naming it
    earliest_not_before: datetime | None
    latest_not_after: datetime | None


class CtCertificate(BaseModel):
    """A downloaded certificate: the CT entry plus the SHA-256 of its DER bytes."""

    crtsh_id: int
    sha256: str
    serial: str | None
    issuer: str | None
    subject: str | None  # the common name crt.sh lists
    names: list[str]
    not_before: datetime | None
    not_after: datetime | None
    entry_timestamp: datetime | None
    precertificate: bool  # a precertificate's fingerprint is not the certificate's; kept out of the graph
    evidence_sha256: str  # the PEM as downloaded


def parse_entries(raw: bytes) -> list[CtEntry]:
    """crt.sh's JSON list, one entry per crt.sh ID (first wins). ParseError for anything else, e.g.
    the HTML error page crt.sh serves with status 200 when a query times out on its side."""
    try:
        data: Any = json.loads(raw)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ParseError(f"crt.sh did not answer with JSON: {exc}") from exc
    if not isinstance(data, list):
        raise ParseError("crt.sh answered with JSON that is not a list")
    out: dict[int, CtEntry] = {}
    for item in data:  # pyright: ignore[reportUnknownVariableType]
        try:
            entry = CtEntry.model_validate(item)
        except ValidationError as exc:
            raise ParseError(f"unexpected crt.sh entry: {exc.errors()[0]['msg']}") from exc
        out.setdefault(entry.id, entry)
    return list(out.values())


def host_name(identity: str) -> tuple[str, bool] | None:
    """(normalised domain, was a wildcard) for a DNS identity; None for anything else (e-mail
    addresses, IP addresses, junk)."""
    value = identity.strip().lower()
    wildcard = value.startswith("*.")
    if wildcard:
        value = value[2:]
    if "@" in value or "*" in value or "." not in value:
        return None
    try:
        name = domain(value)
    except NormalizationError:
        return None
    if name.rsplit(".", 1)[-1].isdigit():  # an IPv4 address in a SAN
        return None
    return name, wildcard


def in_scope(name: str, root: str) -> bool:
    return name == root or name.endswith("." + root)


def scoped_names(entry: CtEntry, root: str) -> list[str]:
    """The entry's DNS names at or under `root`, normalised, wildcards folded onto their parent."""
    out: dict[str, None] = {}
    for identity in entry.identities:
        parsed = host_name(identity)
        if parsed is not None and in_scope(parsed[0], root):
            out[parsed[0]] = None
    return list(out)


def subdomains(entries: list[CtEntry], root: str) -> list[CtSubdomain]:
    """Every name at or under `root` the entries list, newest validity first, then by name."""
    seen: dict[str, CtSubdomain] = {}
    for entry in entries:
        counted: set[str] = set()
        for identity in entry.identities:
            parsed = host_name(identity)
            if parsed is None or not in_scope(parsed[0], root):
                continue
            name, wildcard = parsed
            sub = seen.get(name)
            if sub is None:
                sub = seen[name] = CtSubdomain(
                    name=name, wildcard=False, certificates=0, earliest_not_before=None, latest_not_after=None
                )
            sub.wildcard = sub.wildcard or wildcard
            if name in counted:
                continue
            counted.add(name)
            sub.certificates += 1
            if entry.not_before:
                sub.earliest_not_before = min(filter(None, (sub.earliest_not_before, entry.not_before)))
            if entry.not_after:
                sub.latest_not_after = max(filter(None, (sub.latest_not_after, entry.not_after)))
    ordered = sorted(seen.values(), key=lambda s: s.name)
    ordered.sort(key=lambda s: s.latest_not_after or datetime.min, reverse=True)  # stable: names stay sorted
    return ordered


def newest(entries: list[CtEntry], limit: int) -> list[CtEntry]:
    """The `limit` most recently issued entries (by `not_before`, then crt.sh ID)."""
    return sorted(entries, key=lambda e: (e.not_before or datetime.min, e.id), reverse=True)[:limit]


def der_of(raw: bytes) -> bytes:
    """The DER bytes of a certificate crt.sh served as PEM (or as DER). ParseError otherwise."""
    match = PEM.search(raw)
    if match is None:
        if raw[:1] == b"\x30":  # an ASN.1 SEQUENCE: already DER
            return raw
        raise ParseError("crt.sh did not answer with a certificate")
    try:
        der = base64.b64decode(b"".join(match.group(1).split()), validate=True)
    except (binascii.Error, ValueError) as exc:
        raise ParseError(f"bad PEM from crt.sh: {exc}") from exc
    if der[:1] != b"\x30":
        raise ParseError("bad PEM from crt.sh: not a DER certificate")
    return der


def is_precertificate(der: bytes) -> bool:
    return CT_POISON in der


def fingerprint(der: bytes) -> str:
    return hashlib.sha256(der).hexdigest()


def ftm_time(value: datetime | None) -> str | None:
    """crt.sh times (UTC, no zone) as FtM dates, to the second."""
    return value.replace(microsecond=0, tzinfo=None).isoformat() if value else None
