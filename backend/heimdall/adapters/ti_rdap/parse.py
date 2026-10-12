"""Pure parsing for ti_rdap (04 §3 rule 2): the IANA bootstrap file (RFC 9224) and RDAP domain
responses (RFC 9083). No I/O, so tests run on fixtures."""

from __future__ import annotations

import re
from typing import Any

from pydantic import BaseModel

from heimdall.core.errors import ParseError

# Placeholders registries and registrars put where contact data is withheld (GDPR redaction, privacy
# services). A value matching any of these says nothing about who holds the domain.
_REDACTED = re.compile(
    r"redact|privacy|withheld|not disclosed|non-public|data protected|gdpr|masked|proxy|"
    r"please query|statutory",
    re.IGNORECASE,
)
_EVENTS = {"registration": "registered_at", "expiration": "expires_at", "last changed": "changed_at"}


class Contact(BaseModel):
    """A contact entity of the record (RFC 9083 §5.1), with only what isn't redacted."""

    handle: str | None = None
    name: str | None = None
    org: str | None = None
    email: str | None = None
    country: str | None = None  # ISO code when the address carries one, else the country name

    @property
    def known(self) -> bool:
        return bool(self.name or self.org)


class RdapDomain(BaseModel):
    ldh_name: str
    handle: str | None = None
    status: list[str] = []
    registered_at: str | None = None
    expires_at: str | None = None
    changed_at: str | None = None
    nameservers: list[str] = []
    dnssec: bool | None = None
    registrar: str | None = None
    registrar_iana_id: str | None = None
    abuse_email: str | None = None
    registrant: Contact | None = None
    registrar_url: str | None = None  # the registrar's own RDAP record of the domain, if linked
    source_url: str = ""


# ---------- bootstrap ----------


def bootstrap_services(data: Any) -> dict[str, list[str]]:
    """Label suffix (a TLD, lower-case) → its RDAP base URLs, HTTPS first."""
    try:
        services = data["services"]
        out: dict[str, list[str]] = {}
        for entry in services:
            suffixes, urls = entry[0], entry[1]
            ranked = sorted((str(u) for u in urls), key=lambda u: not u.startswith("https://"))
            for suffix in suffixes:
                out[str(suffix).lower().strip(".")] = ranked
        return out
    except (KeyError, IndexError, TypeError) as exc:
        raise ParseError(f"not an RDAP bootstrap file: {exc}") from exc


def base_urls(services: dict[str, list[str]], domain: str) -> list[str]:
    """The base URLs for a domain: the longest label suffix the bootstrap lists (RFC 9224 §4)."""
    labels = domain.lower().split(".")
    for i in range(len(labels)):
        urls = services.get(".".join(labels[i:]))
        if urls:
            return urls
    return []


def domain_url(base: str, domain: str) -> str:
    return f"{base.rstrip('/')}/domain/{domain}"


# ---------- domain responses ----------


def _clean(value: Any) -> str | None:
    if not isinstance(value, str):
        return None
    value = " ".join(value.split())
    return value if value and not _REDACTED.search(value) else None


def _vcard(entity: dict[str, Any]) -> dict[str, tuple[dict[str, Any], Any]]:
    """The first value of each vCard property (jCard, RFC 7095) as (parameters, value)."""
    out: dict[str, tuple[dict[str, Any], Any]] = {}
    card = entity.get("vcardArray")
    if not (isinstance(card, list) and len(card) == 2 and isinstance(card[1], list)):
        return out
    for prop in card[1]:
        if isinstance(prop, list) and len(prop) >= 4 and isinstance(prop[0], str):
            out.setdefault(prop[0].lower(), (prop[1] if isinstance(prop[1], dict) else {}, prop[3]))
    return out


def _contact(entity: dict[str, Any]) -> Contact:
    card = _vcard(entity)
    email = _clean(card.get("email", ({}, None))[1])
    country: str | None = None
    if "adr" in card:
        params, adr = card["adr"]
        cc = params.get("cc")
        if isinstance(cc, str) and cc.strip():
            country = cc.strip()
        elif isinstance(adr, list) and len(adr) >= 7:
            country = _clean(adr[6])
    return Contact(
        handle=_clean(entity.get("handle")),
        name=_clean(card.get("fn", ({}, None))[1]),
        org=_clean(card.get("org", ({}, None))[1]),
        email=email if email and "@" in email else None,
        country=country,
    )


def _entities(data: dict[str, Any]) -> list[dict[str, Any]]:
    """Every entity of the record, nested ones (a registrar's abuse contact) included."""
    out: list[dict[str, Any]] = []
    stack = list(data.get("entities") or [])
    while stack:
        entity = stack.pop(0)
        if isinstance(entity, dict):
            out.append(entity)  # pyright: ignore[reportUnknownArgumentType]
            stack.extend(entity.get("entities") or [])  # pyright: ignore[reportUnknownMemberType, reportUnknownArgumentType]
    return out


def _with_role(entities: list[dict[str, Any]], role: str) -> dict[str, Any] | None:
    for entity in entities:
        roles = entity.get("roles") or []
        if isinstance(roles, list) and role in roles:
            return entity
    return None


def registrar_link(data: dict[str, Any], own_url: str) -> str | None:
    """The registrar's RDAP record of this domain: a `related` link to RDAP JSON on another URL."""
    for link in data.get("links") or []:
        if not isinstance(link, dict):
            continue
        href, rel, kind = link.get("href"), link.get("rel"), link.get("type")  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
        if (
            rel == "related"
            and kind == "application/rdap+json"
            and isinstance(href, str)
            and href.startswith("https://")
            and "/domain/" in href
            and href.rstrip("/") != own_url.rstrip("/")
        ):
            return href
    return None


def parse_domain(data: Any, source_url: str) -> RdapDomain:
    """An RDAP domain object. Raises `ParseError` for anything else (an error object, another
    object class, a record without its name)."""
    if not isinstance(data, dict) or data.get("objectClassName") != "domain":  # pyright: ignore[reportUnknownMemberType]
        raise ParseError("not an RDAP domain object")
    record: dict[str, Any] = data  # pyright: ignore[reportUnknownVariableType]
    name = record.get("ldhName")
    if not isinstance(name, str) or not name.strip():
        raise ParseError("RDAP domain object without ldhName")
    out = RdapDomain(ldh_name=name.strip().rstrip(".").lower(), source_url=source_url)
    out.handle = _clean(record.get("handle"))
    out.status = [s for s in record.get("status") or [] if isinstance(s, str)]
    for event in record.get("events") or []:
        if isinstance(event, dict):
            field = _EVENTS.get(str(event.get("eventAction", "")).lower())  # pyright: ignore[reportUnknownMemberType, reportUnknownArgumentType]
            date = event.get("eventDate")  # pyright: ignore[reportUnknownMemberType, reportUnknownVariableType]
            if field and isinstance(date, str) and getattr(out, field) is None:
                setattr(out, field, date)
    out.nameservers = sorted(
        {
            ns["ldhName"].strip().rstrip(".").lower()
            for ns in record.get("nameservers") or []
            if isinstance(ns, dict) and isinstance(ns.get("ldhName"), str)  # pyright: ignore[reportUnknownMemberType]
        }
    )
    secure = record.get("secureDNS")
    if isinstance(secure, dict) and isinstance(secure.get("delegationSigned"), bool):  # pyright: ignore[reportUnknownMemberType]
        out.dnssec = secure["delegationSigned"]

    entities = _entities(record)
    if (registrar := _with_role(entities, "registrar")) is not None:
        contact = _contact(registrar)
        out.registrar = contact.org or contact.name
        for public_id in registrar.get("publicIds") or []:
            if isinstance(public_id, dict) and public_id.get("type") == "IANA Registrar ID":  # pyright: ignore[reportUnknownMemberType]
                out.registrar_iana_id = str(public_id.get("identifier"))  # pyright: ignore[reportUnknownMemberType, reportUnknownArgumentType]
    if (abuse := _with_role(entities, "abuse")) is not None:
        out.abuse_email = _contact(abuse).email
    if (registrant := _with_role(entities, "registrant")) is not None:
        contact = _contact(registrant)
        out.registrant = contact if contact.known else None
    out.registrar_url = registrar_link(record, source_url)
    return out
