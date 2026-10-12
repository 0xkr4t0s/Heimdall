"""The pure parts of ai_extract: the model's output schema, the source description, chunking, finding
each cited passage in the text, and ordering entities so links point at entities already emitted.
No I/O.
"""

from __future__ import annotations

import re
from collections.abc import Callable
from dataclasses import dataclass, field

from pydantic import BaseModel

from heimdall.adapters.base import Citation

# What the prompt (extract_entities.v1) asks for. Anything else the model returns is dropped.
SCHEMATA: dict[str, frozenset[str]] = {
    "Person": frozenset(),
    "Organization": frozenset(),
    "Company": frozenset(),
    "PublicBody": frozenset(),
    "UserAccount": frozenset({"owner"}),
    "HdDomain": frozenset(),
    "HdIpAddress": frozenset(),
    "Address": frozenset(),
    "Vessel": frozenset({"owner", "operator"}),
    "Ownership": frozenset({"owner", "asset"}),
    "Employment": frozenset({"employer", "employee"}),
    "Membership": frozenset({"member", "organization"}),
    "Directorship": frozenset({"director", "organization"}),
    "Family": frozenset({"person", "relative"}),
    "Associate": frozenset({"person", "associate"}),
    "UnknownLink": frozenset({"subject", "object"}),
}
MAX_QUOTE = 1000
MAX_VALUE = 2000

# AI-002: a value must appear in the passage it cites. Properties the prompt asks to normalise
# (ISO dates, countries) can't be matched letter for letter: a date needs its year in the passage,
# and the countries and gender (which FtM turns into codes anyway) aren't matched.
DATE_PROPS = frozenset({"birthDate", "incorporationDate", "startDate", "endDate"})
UNMATCHED_PROPS = frozenset({"country", "nationality", "jurisdiction", "flag", "gender"})
PHONE_PROPS = frozenset({"phone"})


# ---- the model's output (structured output, ADR-0010) ----


class ExtractedValue(BaseModel):
    prop: str
    value: str
    quote: str


class ExtractedLink(BaseModel):
    prop: str
    ref: str
    quote: str


class ExtractedEntity(BaseModel):
    ref: str
    type: str
    properties: list[ExtractedValue]
    links: list[ExtractedLink]


class Extraction(BaseModel):
    entities: list[ExtractedEntity]


# ---- the prompt's {{source}} ----

_SOURCES = {
    "text/html": "the visible text of a captured web page",
    "application/xhtml+xml": "the visible text of a captured web page",
    "text/vtt": "a transcript of speech in a video or audio file",
}


def describe_source(mime: str, origin: str, source_url: str | None, original_name: str | None) -> str:
    """What the evidence text is, for the prompt: its kind, then where it came from."""
    what = _SOURCES.get(mime) or (
        "text read from an image (OCR)" if origin == "derived" else "a text document"
    )
    where = f" from {source_url}" if source_url else (f" named {original_name}" if original_name else "")
    return what + where


# ---- chunks ----


def chunks(text: str, size: int, limit: int) -> list[tuple[int, str]]:
    """Up to `limit` pieces of at most `size` characters, as (offset, piece) with
    `text[offset:offset + len(piece)] == piece`. Pieces end at a paragraph or line break, or at
    whitespace, where one is in the second half of the piece."""
    out: list[tuple[int, str]] = []
    start = 0
    while start < len(text) and len(out) < limit:
        end = min(len(text), start + size)
        if end < len(text):
            window = text[start:end]
            for sep in ("\n\n", "\n", " "):
                cut = window.rfind(sep)
                if cut >= size // 2:
                    end = start + cut + len(sep)
                    break
        out.append((start, text[start:end]))
        start = end
    return out


# ---- citations ----

_QUOTE_MARKS = "\"'\u201c\u201d\u2018\u2019\u00ab\u00bb "  # straight, curly and guillemets


def locate(text: str, quote: str) -> tuple[int, int] | None:
    """Where `quote` is in `text`: exactly, then with any run of whitespace matching any other, then
    also ignoring case. Quote marks and ellipses the model wrapped it in don't count."""
    q = quote.strip().strip(_QUOTE_MARKS).removeprefix("...").removesuffix("...").strip()
    q = q.removeprefix("…").removesuffix("…").strip()
    if not q:
        return None
    at = text.find(q)
    if at >= 0:
        return at, at + len(q)
    pattern = r"\s+".join(re.escape(token) for token in q.split())
    for flags in (0, re.IGNORECASE):
        m = re.search(pattern, text, flags)
        if m:
            return m.start(), m.end()
    return None


# ---- plan: what to emit, in which order ----


@dataclass
class Planned:
    """One entity to emit. `links` map a property to refs of other planned entities."""

    ref: str
    schema: str
    props: dict[str, list[str]] = field(default_factory=dict[str, list[str]])
    citations: dict[str, dict[str, Citation]] = field(default_factory=dict[str, dict[str, Citation]])
    links: dict[str, list[str]] = field(default_factory=dict[str, list[str]])
    link_citations: dict[str, dict[str, Citation]] = field(default_factory=dict[str, dict[str, Citation]])


@dataclass
class Plan:
    entities: list[Planned]  # links only point at entities earlier in the list
    dropped: list[str]  # why each left-out value or entity was left out, for the run log


def _fold(value: str) -> str:
    return " ".join(value.split()).casefold()


def supports(prop: str, value: str, passage: str) -> bool:
    """Whether the cited passage states `value` (AI-002): the value, case-folded with whitespace
    collapsed, is in it; a phone's digits are; a date's year is. Countries and gender aren't checked."""
    if prop in UNMATCHED_PROPS:
        return True
    if prop in DATE_PROPS:
        year = re.match(r"\d{4}", value.strip())
        return year is not None and year[0] in passage
    if prop in PHONE_PROPS:
        digits = re.sub(r"\D", "", value)
        return len(digits) >= 5 and digits[-7:] in re.sub(r"\D", "", passage)
    return _fold(value) in _fold(passage)


def _cite(text: str, offset: int, quote: str) -> Citation | None:
    if len(quote) > MAX_QUOTE:
        return None
    span = locate(text, quote)
    if span is None:
        return None
    return Citation(quote=text[span[0] : span[1]], start=offset + span[0], end=offset + span[1])


def plan(extractions: list[tuple[int, str, Extraction]]) -> Plan:
    """Turn each chunk's extraction, as (offset, chunk text, extraction), into entities to emit.

    Values whose quote isn't in the chunk, or whose quote doesn't state them, are dropped (AI-002:
    every statement cites the text that says it), as
    are schemata and links the prompt doesn't offer, links to refs the model never defined, and
    entities left with nothing to state. Refs are scoped to their chunk."""
    dropped: list[str] = []
    found: dict[str, Planned] = {}
    for index, (offset, text, extraction) in enumerate(extractions):
        for ent in extraction.entities:
            if ent.type not in SCHEMATA:
                dropped.append(f"{ent.ref}: schema {ent.type!r} is not offered")
                continue
            ref = f"{index}:{ent.ref}"
            item = found.setdefault(ref, Planned(ref=ref, schema=ent.type))
            if item.schema != ent.type:
                dropped.append(f"{ent.ref}: defined twice with different schemata")
                continue
            for v in ent.properties:
                value = v.value.strip()
                if not value or len(value) > MAX_VALUE:
                    dropped.append(f"{ent.ref}.{v.prop}: empty or too long")
                    continue
                if v.prop in SCHEMATA[ent.type]:
                    dropped.append(f"{ent.ref}.{v.prop}: is a link, not a value")
                    continue
                cite = _cite(text, offset, v.quote)
                if cite is None:
                    dropped.append(f"{ent.ref}.{v.prop}: quote not found in the text")
                    continue
                if not supports(v.prop, value, cite.quote):
                    dropped.append(f"{ent.ref}.{v.prop}: {value[:80]!r} is not in its quote")
                    continue
                if value not in item.props.setdefault(v.prop, []):
                    item.props[v.prop].append(value)
                    item.citations.setdefault(v.prop, {})[value] = cite
            for link in ent.links:
                if link.prop not in SCHEMATA[ent.type]:
                    dropped.append(f"{ent.ref}.{link.prop}: not a link of {ent.type}")
                    continue
                cite = _cite(text, offset, link.quote)
                if cite is None:
                    dropped.append(f"{ent.ref}.{link.prop}: quote not found in the text")
                    continue
                target = f"{index}:{link.ref}"
                if target not in item.links.setdefault(link.prop, []):
                    item.links[link.prop].append(target)
                    item.link_citations.setdefault(link.prop, {})[target] = cite

    ordered: list[Planned] = []
    done: set[str] = set()
    pending = list(found.values())
    while pending:
        ready = [p for p in pending if all(t in done for ts in p.links.values() for t in ts)]
        if not ready:
            # Links to refs never defined (or dropped) go; if none did, it's a cycle: cut it.
            alive = done | {q.ref for q in pending}
            if not _cut(pending, dropped, alive.__contains__):
                _cut(pending[:1], dropped, done.__contains__)
            continue
        for p in ready:
            pending.remove(p)
            if not any(p.props.values()) and not any(p.links.values()):
                dropped.append(f"{p.ref}: nothing cited to state")
                continue
            ordered.append(p)
            done.add(p.ref)
    return Plan(entities=ordered, dropped=dropped)


def _cut(items: list[Planned], dropped: list[str], keep: Callable[[str], bool]) -> bool:
    """Drop the links `keep` turns down. True when any went."""
    cut = False
    for p in items:
        for prop, targets in p.links.items():
            kept = [t for t in targets if keep(t)]
            for t in targets:
                if t not in kept:
                    dropped.append(
                        f"{p.ref.split(':', 1)[1]}.{prop}: link to {t.split(':', 1)[1]} unresolved"
                    )
                    cut = True
            p.links[prop] = kept
            p.link_citations[prop] = {t: c for t, c in p.link_citations[prop].items() if t in kept}
    return cut
