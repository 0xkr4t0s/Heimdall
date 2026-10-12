"""Turning an emitted `props` mapping into statement values (03 §1, §3, §5). Pure, no I/O.

Every value is cleaned by its FtM property type (dates to ISO prefixes, emails, countries, ...) and a
value FtM can't clean raises `InvalidProps` instead of being dropped, so an adapter learns about a bad
parse in its own tests. Each value also gets `value_norm`, the pivot form "all entities with this
email" looks up: the 03 §3 rule for its type or property, otherwise case-folded with whitespace
collapsed. Long text (`text`, `html`, `json`) and values over `PIVOT_MAX` characters aren't pivots
and get no `value_norm`, which keeps the pivot indexes small.
"""

from __future__ import annotations

from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass, field
from typing import Any

from followthemoney.property import Property
from followthemoney.proxy import EntityProxy
from followthemoney.schema import Schema

from heimdall.graph import normalize as n
from heimdall.graph.model import model

PIVOT_MAX = 1000
NOT_PIVOTS = frozenset({"text", "html", "json"})


class InvalidProps(ValueError):
    """The schema or a property name or value can't be stored. The message names the culprit."""


@dataclass(frozen=True)
class CleanValue:
    prop: str
    prop_type: str
    value: str
    value_norm: str | None
    raw: str = field(default="", compare=False)  # the value as given, before cleaning


def _folded(value: str) -> str:
    return " ".join(value.split()).casefold()


# 03 §3 rules by property name (strong identifiers), then by FtM type.
_BY_PROP: dict[str, Callable[[str], str]] = {
    "username": n.username_canonical,
    "icao24": n.icao24,
    "imoNumber": n.imo,
    "mmsi": n.mmsi,
    "leiCode": n.lei,
    "onionAddress": n.onion,
    "registrableDomain": n.domain,
    "canonicalUrl": n.canonical_url,
}
_BY_SCHEMA_PROP: dict[tuple[str, str], Callable[[str], str]] = {
    ("HdDomain", "name"): n.domain,
    ("HdCertificate", "sha256"): n.sha256_hex,
}
_BY_TYPE: dict[str, Callable[[str], str]] = {
    "email": n.email,
    "url": n.canonical_url,
    "ip": n.ip,
    "phone": n.phone,
}


def value_norm(schema: Schema, prop: Property, value: str) -> str | None:
    """The pivot form of a cleaned value, or `None` when the value isn't a pivot."""
    if prop.type.name in NOT_PIVOTS or prop.type.name == "entity":
        return None
    rule = (
        _BY_SCHEMA_PROP.get((schema.name, prop.name))
        or _BY_PROP.get(prop.name)
        or _BY_TYPE.get(prop.type.name)
    )
    try:
        normed = rule(value) if rule is not None else _folded(value)
    except n.NormalizationError:
        normed = _folded(value)
    return normed if len(normed) <= PIVOT_MAX else None


def get_schema(name: str) -> Schema:
    """A concrete schema of the Heimdall model; abstract ones (`Thing`, `Interval`) can't be emitted."""
    schema = model.get(name)
    if schema is None:
        raise InvalidProps(f"no such schema: {name}")
    if schema.abstract:
        raise InvalidProps(f"{name} is abstract; emit one of its concrete schemata")
    return schema


def _values(raw: Any) -> list[str]:
    items: Iterable[Any] = [raw] if isinstance(raw, str | int | float) or raw is None else raw
    out: list[str] = []
    for item in items:
        if item is None:
            continue
        text = str(item).strip()
        if text:
            out.append(text)
    return out


def clean_props(
    schema_name: str,
    props: Mapping[str, Any],
    *,
    on_invalid: Callable[[str], None] | None = None,
) -> list[CleanValue]:
    """Clean every value of `props` for `schema_name`. Values are a string or a list of strings;
    blanks are skipped. Entity-typed values (e.g. `Ownership.owner`) are entity IDs and are kept as
    given; the store checks they exist in the case. Duplicates collapse to one value.

    An unknown property or a value its type can't hold raises `InvalidProps`, unless `on_invalid` is
    given: then it gets the message and the value is skipped (AI output, where a stray value
    shouldn't sink the rest)."""
    schema = get_schema(schema_name)

    def invalid(message: str) -> None:
        if on_invalid is None:
            raise InvalidProps(message)
        on_invalid(message)

    proxy: EntityProxy = model.make_entity(schema)
    # Countries first: FtM reads them off the entity to clean national phone numbers.
    ordered = sorted(props.items(), key=lambda kv: kv[0] != "country")
    out: dict[tuple[str, str], CleanValue] = {}
    for name, raw in ordered:
        prop = schema.get(name)
        if prop is None:
            invalid(f"{schema.name} has no property {name!r}")
            continue
        if prop.stub:
            invalid(f"{schema.name}.{name} is a reverse property; emit it from the other side")
            continue
        for text in _values(raw):
            cleaned = text if prop.type.name == "entity" else prop.type.clean(text, proxy=proxy)
            if cleaned is None and prop.type.name == "phone":
                region = next(iter(proxy.countries), None)
                try:
                    cleaned = n.phone(text, region)
                except n.NormalizationError:
                    cleaned = None
            if cleaned is None:
                invalid(f"{schema.name}.{name}: not a valid {prop.type.name}: {text[:200]!r}")
                continue
            proxy.add(prop, cleaned, cleaned=True)
            out.setdefault(
                (name, cleaned),
                CleanValue(name, prop.type.name, cleaned, value_norm(schema, prop, cleaned), raw=text),
            )
    return list(out.values())


def caption(schema_name: str, entity_id: str, values: Iterable[tuple[str, str]]) -> str:
    """FtM's caption for an entity holding these (prop, value) pairs."""
    proxy = model.make_entity(schema_name)
    proxy.id = entity_id
    for prop, value in values:
        proxy.add(prop, value, cleaned=True, quiet=True)
    return proxy.caption[:500]


def pivot_forms(value: str) -> list[str]:
    """Every `value_norm` a raw search value could have been stored as: folded, and each 03 §3 rule
    that accepts it (`Foo@Example.com` → `foo@example.com`, `@JohnDoe` → `johndoe`)."""
    raw = value.strip()
    if not raw:
        return []
    forms = {_folded(raw)}
    for rule in (*_BY_TYPE.values(), *_BY_PROP.values(), *_BY_SCHEMA_PROP.values()):
        try:
            forms.add(rule(raw))
        except n.NormalizationError:
            continue
    return sorted(f for f in forms if f and len(f) <= PIVOT_MAX)
