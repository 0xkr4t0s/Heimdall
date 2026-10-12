"""Every adapter's `[pivot]` table names a real input kind and a field of its input (GRAPH-007)."""

from __future__ import annotations

from heimdall.adapters.registry import Registry
from heimdall.graph.model import model
from heimdall.jobs.pivots import MEDIA_KINDS

KINDS = {"Url", "Evidence", *MEDIA_KINDS.values()}


def test_graph007_pivot_tables_name_input_fields() -> None:
    offered = 0
    for reg in Registry.discover(environ={}):
        for kind, field in reg.adapter.meta.pivot.items():
            assert kind in KINDS or model.get(kind) is not None, (reg.name, kind)
            assert field in reg.adapter.Input.model_fields, (reg.name, field)
            offered += 1
    assert offered >= 8
