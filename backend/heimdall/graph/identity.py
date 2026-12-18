"""Entity IDs and cross-case fingerprints (03 §3).

An entity with a strong identifier gets `hd-` + SHA-1 of (case, schema, normalised identifier), so the
same thing emitted twice in a case lands on the same ID. One without gets `hd-u-<ulid>`. The
fingerprint drops the case and uses the schema *family* (`Company`, `Organization` and `PublicBody`
are all `LegalEntity`), so GRAPH-006 can find the same thing across cases.

Identifiers that reference another entity (an `HdDnsRecord`'s domain, an `HdMediaFrame`'s video, an
`HdUsesCertificate`'s domain and certificate, the two ends of an `HdResolvesTo` or a role-bearing
`UnknownLink`, an `HdGeolocation`'s subject) use that entity's ID, which is case-scoped, so their fingerprints only match within a case.
"""

from __future__ import annotations

import hashlib
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass

from heimdall.core.canonical import canonical_json
from heimdall.core.ids import new_id
from heimdall.graph import normalize as n
from heimdall.graph.model import model

Props = Mapping[str, str | Sequence[str]]
Key = tuple[str, ...]


def _first(props: Props, name: str) -> str | None:
    value = props.get(name, ())
    for item in [value] if isinstance(value, str) else value:
        if item.strip():
            return item.strip()
    return None


def _one(prop: str, rule: Callable[[str], str]) -> Callable[[Props], Key | None]:
    def key(props: Props) -> Key | None:
        value = _first(props, prop)
        return (rule(value),) if value is not None else None

    return key


def _plain(value: str) -> str:
    return value.strip()


def _folded(value: str) -> str:
    return " ".join(value.split()).casefold()


# DNS values that are host names normalise as domains, addresses as IPs; anything else (TXT, ...) as found.
_DNS_NAME_TYPES = frozenset({"CNAME", "NS", "PTR", "MX", "DNAME"})
_DNS_ADDRESS_TYPES = frozenset({"A", "AAAA"})


def _dns_record(props: Props) -> Key | None:
    domain_id, rrtype, value = (_first(props, p) for p in ("domain", "rrtype", "value"))
    if domain_id is None or rrtype is None or value is None:
        return None
    rrtype = rrtype.upper()
    if rrtype in _DNS_ADDRESS_TYPES:
        value = n.ip(value)
    elif rrtype in _DNS_NAME_TYPES:
        value = n.domain(value.split()[-1])  # MX: "10 mail.example.com"
    return (domain_id, rrtype, value)


def _pair(
    first: str, first_rule: Callable[[str], str], second: str, second_rule: Callable[[str], str]
) -> Callable[[Props], Key | None]:
    def key(props: Props) -> Key | None:
        a, b = _first(props, first), _first(props, second)
        return (first_rule(a), second_rule(b)) if a is not None and b is not None else None

    return key


def _role_link(props: Props) -> Key | None:
    """An `UnknownLink` with a role (e.g. a domain's "registrant") is one link per (subject, object,
    role), so stating it again adds statements, not another link. One without a role has no key."""
    subject, obj, role = (_first(props, p) for p in ("subject", "object", "role"))
    if subject is None or obj is None or role is None:
        return None
    return (subject, obj, _folded(role))


def _web_result(props: Props) -> Key | None:
    url = _first(props, "canonicalUrl") or _first(props, "url")
    return (n.canonical_url(url),) if url is not None else None


def _media_frame(props: Props) -> Key | None:
    media, offset = _first(props, "sourceMedia"), _first(props, "offsetMs")
    if media is None or offset is None:
        return None
    try:
        offset_ms = int(float(offset))
    except ValueError as exc:
        raise n.NormalizationError(f"not an offset in ms: {offset!r}") from exc
    return (media, str(offset_ms))


def _vessel(props: Props) -> Key | None:
    imo_number, mmsi_number = _first(props, "imoNumber"), _first(props, "mmsi")
    if imo_number is None and mmsi_number is None:
        return None
    return (n.vessel(imo_number, mmsi_number),)


def _legal_entity(props: Props) -> Key | None:
    lei_code = _first(props, "leiCode")
    jurisdiction, number = _first(props, "jurisdiction"), _first(props, "registrationNumber")
    if lei_code is None and (jurisdiction is None or number is None):
        return None
    return (n.company(jurisdiction, number, lei_code),)


@dataclass(frozen=True)
class StrongId:
    """How one schema's strong identifier is read from its properties."""

    family: str
    key: Callable[[Props], Key | None]


_LEGAL_ENTITY = StrongId("LegalEntity", _legal_entity)

STRONG_IDS: dict[str, StrongId] = {
    # Heimdall extensions (03 §2.2)
    "HdDomain": StrongId("HdDomain", _one("name", n.domain)),
    "HdIpAddress": StrongId("HdIpAddress", _one("ipAddress", n.ip)),
    "HdCertificate": StrongId("HdCertificate", _one("sha256", n.sha256_hex)),
    "HdDnsRecord": StrongId("HdDnsRecord", _dns_record),
    "HdResolvesTo": StrongId("HdResolvesTo", _pair("domain", _plain, "ipAddress", _plain)),
    "HdBreach": StrongId("HdBreach", _pair("source", n.platform, "name", _folded)),
    "HdWebResult": StrongId("HdWebResult", _web_result),
    "HdMediaFrame": StrongId("HdMediaFrame", _media_frame),
    "HdProfileLink": StrongId("HdProfileLink", _pair("account", _plain, "page", _plain)),
    "HdOnionService": StrongId("HdOnionService", _one("onionAddress", n.onion)),
    "HdConflictEvent": StrongId("HdConflictEvent", _pair("source", n.platform, "sourceEventId", _plain)),
    "HdAirplane": StrongId("HdAirplane", _one("icao24", n.icao24)),
    "HdGeolocation": StrongId("HdGeolocation", _pair("subject", _plain, "investigation", _plain)),
    "HdUsesCertificate": StrongId("HdUsesCertificate", _pair("domain", _plain, "certificate", _plain)),
    # FtM core
    "UserAccount": StrongId("UserAccount", _pair("service", n.platform, "username", n.username_canonical)),
    "Vessel": StrongId("Vessel", _vessel),
    "UnknownLink": StrongId("UnknownLink", _role_link),
    "LegalEntity": _LEGAL_ENTITY,
    "Company": _LEGAL_ENTITY,
    "Organization": _LEGAL_ENTITY,
    "PublicBody": _LEGAL_ENTITY,
}


def strong_key(schema: str, props: Props) -> Key | None:
    """The normalised strong identifier, or `None` when the schema has none or the props lack it.
    Raises `KeyError` for a schema the model doesn't know and `NormalizationError` for a malformed
    identifier, so a bad value never silently becomes an unkeyed entity."""
    if model.get(schema) is None:
        raise KeyError(f"no such schema: {schema}")
    strong = STRONG_IDS.get(schema)
    return strong.key(props) if strong is not None else None


def _sha1(parts: Sequence[str]) -> str:
    return hashlib.sha1(canonical_json(list(parts)).encode(), usedforsecurity=False).hexdigest()


def entity_id(case_id: str, schema: str, props: Props) -> str:
    """`hd-<sha1>` for an entity with a strong identifier, otherwise a fresh `hd-u-<ulid>`."""
    key = strong_key(schema, props)
    if key is None:
        return f"hd-u-{new_id()}"
    return f"hd-{_sha1([case_id, schema, *key])}"


def fingerprint(schema: str, props: Props) -> str | None:
    """Case-independent SHA-1 of (schema family, strong identifier); `None` without one."""
    key = strong_key(schema, props)
    if key is None:
        return None
    return _sha1([STRONG_IDS[schema].family, *key])
