"""Rules of the agent runtime that need no database (13 §4, §6; GEO-011, GEO-014).

The runtime itself is `heimdall.jobs.agent`: it owns `investigation.agent` and turns rounds and tool
calls into jobs. This module holds what it decides with: which adapters are tools, which of them
run without asking, and how a finished call is cut down for the next round.
"""

from __future__ import annotations

import json
from collections.abc import Iterable
from typing import Any

from heimdall.geoint.types import ToolRequest
from heimdall.geoint.vocab import TOOLS

RESULTS_MAX = 20  # results of one call the next round gets
RESULT_CHARS = 4000  # a result payload longer than this (as JSON) is cut
EVIDENCE_MAX = 30
DETAIL_CHARS = 500


def matches(name: str, patterns: Iterable[str]) -> bool:
    """True when `name` is one of `patterns`; a pattern ending in `*` matches a prefix (`revimg_*`)."""
    for pattern in patterns:
        if pattern.endswith("*"):
            if name.startswith(pattern[:-1]):
                return True
        elif name == pattern:
            return True
    return False


def is_tool(adapter: str) -> bool:
    """Whether an adapter is in the closed tool list (13 §6): only those are ever offered to the agent."""
    return matches(adapter, TOOLS)


def is_auto(adapter: str, auto_tools: Iterable[str]) -> bool:
    """Whether the tool runs without asking (`HEIMDALL_GEOINT__AUTO_TOOLS`); the rest are outside tools."""
    return matches(adapter, auto_tools)


def unique_requests(requests: Iterable[ToolRequest]) -> list[ToolRequest]:
    """A round's requests without repeats of the same tool on the same input; the first one stays."""
    seen: set[str] = set()
    out: list[ToolRequest] = []
    for r in requests:
        key = json.dumps([r.tool, r.input], sort_keys=True, separators=(",", ":"), default=str)
        if key not in seen:
            seen.add(key)
            out.append(r)
    return out


def cut_result(kind: str, payload: dict[str, Any]) -> dict[str, Any]:
    """One run result for the next round: whole when short, else the start of its JSON."""
    text = json.dumps(payload, separators=(",", ":"), default=str)
    if len(text) <= RESULT_CHARS:
        return {"kind": kind, "payload": payload}
    return {"kind": kind, "truncated": True, "text": text[:RESULT_CHARS]}


def cut(text: str | None, limit: int = DETAIL_CHARS) -> str:
    text = (text or "").strip()
    return text if len(text) <= limit else text[: limit - 1] + "…"
