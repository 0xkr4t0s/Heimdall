"""Edges derived from one entity's entity-typed statements (03 §4, ADR-0020). Pure, no I/O.

An edge schema (FtM `edge: true`, e.g. `Ownership`, `HdResolvesTo`) becomes one edge per
(source, target) pair, labelled by the interval entity. Any other entity-typed property
(`UserAccount.owner`, `HdMediaFrame.sourceMedia`, an edge entity's `proof`) becomes an edge from the
entity holding it to the entity it names, labelled by the property.
"""

from __future__ import annotations

from collections.abc import Iterable
from dataclasses import dataclass

from heimdall.graph.model import model


@dataclass(frozen=True)
class EdgeSpec:
    source_id: str
    target_id: str
    rel_entity_id: str | None
    schema: str
    prop: str | None
    directed: bool


def edges_for(schema_name: str, entity_id: str, values: Iterable[tuple[str, str]]) -> list[EdgeSpec]:
    """`values` are the entity's live (prop, value) pairs; only entity-typed ones produce edges."""
    schema = model.get(schema_name)
    if schema is None:
        return []
    refs: dict[str, list[str]] = {}
    for prop_name, value in values:
        prop = schema.get(prop_name)
        if prop is not None and prop.type.name == "entity" and value not in refs.setdefault(prop_name, []):
            refs[prop_name].append(value)
    out: list[EdgeSpec] = []
    paired: set[str] = set()
    if schema.edge and schema.edge_source and schema.edge_target:
        paired = {schema.edge_source, schema.edge_target}
        for source in refs.get(schema.edge_source, []):
            for target in refs.get(schema.edge_target, []):
                out.append(EdgeSpec(source, target, entity_id, schema.name, None, schema.edge_directed))
    for prop_name, targets in refs.items():
        if prop_name in paired:
            continue
        out.extend(EdgeSpec(entity_id, target, None, schema.name, prop_name, True) for target in targets)
    return out
