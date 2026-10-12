"""Scoring (08 §6): entity and relation precision and recall, citation validity, and the merge gate.

Entities and relations are scored on what `ai_extract` would propose: the model's answer after
`parse.plan`, which drops values whose quote isn't in the text. Citation validity is scored on the
model's raw answer, so it shows how often the model cites badly, before the adapter cleans up.

A proposed entity matches an expected one when one of its schemata fits and one of its identifying
values (`IDENT_PROPS`) is one of the expected names (compared with `corpus.fold`). Each expected
entity is matched once; a second proposal for the same thing is a false positive (the prompt asks
for one entity per real-world thing). Proposals that match an `optional` expectation don't count
either way. Relations are compared on their schema and the expected entities at both ends.
"""

from __future__ import annotations

import itertools
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field

from heimdall.adapters.ai_extract.parse import MAX_QUOTE, Extraction, Planned, locate, plan, supports
from heimdall.ai_eval.corpus import (
    RELATION_ENDS,
    UNDIRECTED,
    Document,
    ExpectedEntity,
    ExpectedRelation,
    fold,
)

IDENT_PROPS = (
    "name",
    "alias",
    "username",
    "email",
    "ipAddress",
    "full",
    "street",
    "city",
    "imoNumber",
    "mmsi",
    "registrationNumber",
)

# The gate (08 §6): what a prompt or model change has to reach before it merges.
THRESHOLDS: dict[str, float] = {"entity.precision": 0.85, "citation.validity": 0.95}
MAX_DROP = 0.05  # on any metric, against the stored baseline
MIN_SUPPORT = 5  # per-schema metrics are compared with the baseline only with this many items behind them
OVERALL = ("entity.precision", "entity.recall", "relation.precision", "relation.recall", "citation.validity")


@dataclass
class Counts:
    """Precision is counted under the proposed schema (`tp`, `fp`), recall under the expected one's
    first schema (`found`, `fn`): a company proposed as an Organization is a hit for Organization's
    precision and for Company's recall."""

    tp: int = 0
    fp: int = 0
    found: int = 0
    fn: int = 0

    def add(self, other: Counts) -> None:
        self.tp += other.tp
        self.fp += other.fp
        self.found += other.found
        self.fn += other.fn


@dataclass
class DocScore:
    doc: str
    entities: dict[str, Counts] = field(default_factory=dict[str, Counts])  # by schema
    relations: dict[str, Counts] = field(default_factory=dict[str, Counts])
    citations_valid: int = 0
    citations_total: int = 0
    missed: list[str] = field(default_factory=list[str])  # expected, not proposed
    spurious: list[str] = field(default_factory=list[str])  # proposed, not expected
    bad_citations: list[str] = field(default_factory=list[str])
    error: str | None = None  # the model couldn't be asked; everything expected counts as missed


def _bucket(table: dict[str, Counts], schema: str) -> Counts:
    return table.setdefault(schema, Counts())


# ---- citations ----


def check_citations(extractions: list[tuple[int, str, Extraction]], score: DocScore) -> None:
    """Every value's quote must be in the text and state the value (`parse.supports`); every link's
    quote must be in the text."""
    for _, text, extraction in extractions:
        for ent in extraction.entities:
            for v in ent.properties:
                score.citations_total += 1
                span = locate(text, v.quote) if len(v.quote) <= MAX_QUOTE else None
                if span is not None and supports(v.prop, v.value.strip(), text[span[0] : span[1]]):
                    score.citations_valid += 1
                else:
                    why = "not in the text" if span is None else "doesn't state it"
                    score.bad_citations.append(f"{ent.type}.{v.prop} {v.value[:60]!r}: quote {why}")
            for link in ent.links:
                score.citations_total += 1
                if len(link.quote) <= MAX_QUOTE and locate(text, link.quote) is not None:
                    score.citations_valid += 1
                else:
                    score.bad_citations.append(f"{ent.type}.{link.prop}: quote not in the text")


# ---- entities ----


def _idents(p: Planned) -> set[str]:
    return {fold(v) for prop in IDENT_PROPS for v in p.props.get(prop, [])} - {""}


def _caption(p: Planned) -> str:
    value = next((p.props[k][0] for k in IDENT_PROPS if p.props.get(k)), "?")
    return f"{p.schema} {value!r}"


def _pick[T](candidates: list[T], optional: Mapping[int, bool], matched: set[int]) -> int | None:
    """Index of the candidate to match: an unmatched required one, else an optional one, else one
    already matched (a duplicate)."""
    order = sorted(
        range(len(candidates)),
        key=lambda i: 0 if not optional[i] and i not in matched else 1 if optional[i] else 2,
    )
    return order[0] if order else None


def _match_entities(
    planned: list[Planned], expected: list[ExpectedEntity], score: DocScore
) -> dict[str, str]:
    """Score the proposed entities; map each proposal's ref to the expected id it matched."""
    names = [{fold(n) for n in e.names} for e in expected]
    matched: set[str] = set()
    mapping: dict[str, str] = {}
    for p in planned:
        if p.schema in RELATION_ENDS:
            continue
        keys = _idents(p)
        cands = [e for e, ns in zip(expected, names, strict=True) if p.schema in e.schemata and keys & ns]
        at = _pick(
            cands,
            {i: e.optional for i, e in enumerate(cands)},
            {i for i, e in enumerate(cands) if e.id in matched},
        )
        if at is None:
            _bucket(score.entities, p.schema).fp += 1
            score.spurious.append(_caption(p))
            continue
        hit = cands[at]
        mapping[p.ref] = hit.id
        if hit.optional:
            matched.add(hit.id)
        elif hit.id in matched:
            _bucket(score.entities, p.schema).fp += 1
            score.spurious.append(f"{_caption(p)} (a second entity for {hit.names[0]!r})")
        else:
            _bucket(score.entities, p.schema).tp += 1
            _bucket(score.entities, hit.schemata[0]).found += 1
            matched.add(hit.id)
    for e in expected:
        if not e.optional and e.id not in matched:
            _bucket(score.entities, e.schemata[0]).fn += 1
            score.missed.append(f"{e.schemata[0]} {e.names[0]!r}")
    return mapping


# ---- relations ----

Key = tuple[str, str | None, str, str]  # schema, prop (for a link on an entity), from id, to id


def _canonical(schema: str, prop: str | None, a: str, b: str) -> Key:
    if schema in UNDIRECTED:
        a, b = sorted((a, b))
    return (schema, prop, a, b)


def _proposed_relations(planned: list[Planned], mapping: Mapping[str, str]) -> tuple[set[Key], list[str]]:
    """The relations proposed, between expected ids, and labels for those with an end that matched
    nothing (each a false positive)."""
    keys: set[Key] = set()
    loose: list[str] = []
    for p in planned:
        pairs: Iterable[tuple[str | None, str | None, str | None]]
        if p.schema in RELATION_ENDS:
            a, b = RELATION_ENDS[p.schema]
            pairs = (
                (None, x, y) for x, y in itertools.product(p.links.get(a) or [None], p.links.get(b) or [None])
            )
        else:
            pairs = ((prop, p.ref, t) for prop, targets in p.links.items() for t in targets)
        for prop, x, y in pairs:
            ends = (mapping.get(x) if x else None, mapping.get(y) if y else None)
            if ends[0] is None or ends[1] is None:
                loose.append(
                    f"{p.schema}{'.' + prop if prop else ''} with an end that matches nothing expected"
                )
            else:
                keys.add(_canonical(p.schema, prop, ends[0], ends[1]))
    return keys, loose


def _fits(key: Key, rel: ExpectedRelation) -> bool:
    schema, prop, a, b = key
    if schema not in rel.schemata or prop != rel.prop:
        return False
    return (a, b) == (rel.from_, rel.to) or (schema in UNDIRECTED and (b, a) == (rel.from_, rel.to))


def _match_relations(
    planned: list[Planned], mapping: Mapping[str, str], expected: list[ExpectedRelation], score: DocScore
) -> None:
    keys, loose = _proposed_relations(planned, mapping)
    for label in loose:
        _bucket(score.relations, label.split(" ", 1)[0].split(".", 1)[0]).fp += 1
        score.spurious.append(label)
    matched: set[int] = set()
    for key in sorted(keys, key=lambda k: (k[0], k[1] or "", k[2], k[3])):
        idx = [i for i, r in enumerate(expected) if _fits(key, r)]
        at = _pick(
            idx,
            {j: expected[i].optional for j, i in enumerate(idx)},
            {j for j, i in enumerate(idx) if i in matched},
        )
        label = f"{key[0]}{'.' + key[1] if key[1] else ''} {key[2]} -> {key[3]}"
        if at is None:
            _bucket(score.relations, key[0]).fp += 1
            score.spurious.append(label)
            continue
        i = idx[at]
        if expected[i].optional:
            matched.add(i)
        elif i in matched:
            _bucket(score.relations, key[0]).fp += 1
            score.spurious.append(f"{label} (stated twice)")
        else:
            _bucket(score.relations, key[0]).tp += 1
            _bucket(score.relations, expected[i].schemata[0]).found += 1
            matched.add(i)
    for i, r in enumerate(expected):
        if not r.optional and i not in matched:
            _bucket(score.relations, r.schemata[0]).fn += 1
            score.missed.append(f"{r.schemata[0]}{'.' + r.prop if r.prop else ''} {r.from_} -> {r.to}")


# ---- one document ----


def score_doc(doc: Document, extractions: list[tuple[int, str, Extraction]]) -> DocScore:
    """Score the model's answers for one document, given per chunk as (offset, chunk, extraction)."""
    score = DocScore(doc=doc.name)
    check_citations(extractions, score)
    planned = plan(extractions).entities
    mapping = _match_entities(planned, doc.expected.entities, score)
    _match_relations(planned, mapping, doc.expected.relations, score)
    return score


def failed_doc(doc: Document, error: str) -> DocScore:
    """A document the model couldn't answer for: everything it should have found is missed."""
    score = score_doc(doc, [])
    score.error = error
    return score


# ---- the corpus ----


@dataclass
class Totals:
    metrics: dict[str, float]  # e.g. "entity.precision", "relation.Ownership.recall"
    support: dict[str, int]  # how many items each metric rests on


def _ratios(prefix: str, c: Counts, metrics: dict[str, float], support: dict[str, int]) -> None:
    if c.tp + c.fp:
        metrics[f"{prefix}.precision"] = c.tp / (c.tp + c.fp)
        support[f"{prefix}.precision"] = c.tp + c.fp
    if c.found + c.fn:
        metrics[f"{prefix}.recall"] = c.found / (c.found + c.fn)
        support[f"{prefix}.recall"] = c.found + c.fn


def totals(scores: list[DocScore]) -> Totals:
    """Micro-averaged over the corpus, overall and per schema. A metric with nothing behind it (no
    proposals of a schema, say) is left out rather than given as 0 or 1."""
    metrics: dict[str, float] = {}
    support: dict[str, int] = {}
    for kind in ("entity", "relation"):
        overall = Counts()
        by_schema: dict[str, Counts] = {}
        for s in scores:
            for schema, c in (s.entities if kind == "entity" else s.relations).items():
                overall.add(c)
                _bucket(by_schema, schema).add(c)
        _ratios(kind, overall, metrics, support)
        for schema in sorted(by_schema):
            _ratios(f"{kind}.{schema}", by_schema[schema], metrics, support)
    valid = sum(s.citations_valid for s in scores)
    total = sum(s.citations_total for s in scores)
    if total:
        metrics["citation.validity"] = valid / total
        support["citation.validity"] = total
    return Totals(metrics=metrics, support=support)


def gate(current: Totals, baseline: Totals | None, *, errors: int = 0) -> list[str]:
    """Why this run may not merge (08 §6); empty when it may. Per-schema metrics are compared with
    the baseline only when both runs have `MIN_SUPPORT` items behind them, so one entity more or
    less on a rare schema doesn't block a change."""
    failures: list[str] = []
    if errors:
        failures.append(f"{errors} document(s) could not be scored")
    for name, minimum in THRESHOLDS.items():
        value = current.metrics.get(name)
        if value is None:
            failures.append(f"{name}: nothing to measure")
        elif value < minimum:
            failures.append(f"{name} {value:.3f} is below {minimum:.2f}")
    if baseline is None:
        return failures
    for name, before in sorted(baseline.metrics.items()):
        now = current.metrics.get(name)
        if name not in OVERALL and (
            baseline.support.get(name, 0) < MIN_SUPPORT or current.support.get(name, 0) < MIN_SUPPORT
        ):
            continue
        if now is None:
            failures.append(f"{name}: in the baseline ({before:.3f}) but not measured now")
        elif before - now > MAX_DROP + 1e-9:
            failures.append(
                f"{name} dropped {before - now:.3f} from the baseline ({before:.3f} -> {now:.3f})"
            )
    return failures
