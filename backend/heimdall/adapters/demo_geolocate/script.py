"""The script a `demo_geolocate` run plays: one entry per round. Pure, no I/O."""

from __future__ import annotations

import json
from typing import Any

from pydantic import BaseModel, ConfigDict, Field, TypeAdapter, ValidationError

from heimdall.core.errors import InvalidInput, ParseError
from heimdall.geoint.types import CandidateIn, ClueIn, ToolRequest

SUBJECT = "$subject"  # the investigation's subject (SHA-256)
LAST_EVIDENCE = "$last_evidence"  # the newest evidence the previous round's tools captured
CLUES = "$clues"  # in a candidate's `supports`: the clues this round added


class RoundScript(BaseModel):
    model_config = ConfigDict(extra="forbid")
    note: str = Field(default="", max_length=2000)
    """The round's reasoning line in the trail."""
    clues: list[ClueIn] = []
    candidates: list[CandidateIn] = []
    tools: list[ToolRequest] = []
    done: str | None = None
    input_tokens: int = Field(default=0, ge=0)
    """Reported as used, as a real round reports what its model calls took."""
    fail: str | None = None
    """Fail the round with this message, after its trail step."""
    wait_s: float = Field(default=0, ge=0, le=600)
    """Stay in the round this long (or until cancelled) before ending it."""


_SCRIPT = TypeAdapter(list[RoundScript])

DEFAULT_SCRIPT: list[RoundScript] = [
    RoundScript(
        note="Demo round 1: look at the file's metadata.",
        tools=[
            ToolRequest(tool="media_metadata", input={"media_sha256": SUBJECT}, reason="demo: read metadata")
        ],
    ),
    RoundScript(
        note="Demo round 2: nothing more in the script.",
        clues=[ClueIn(type="other", summary="Demo clue from the scripted agent; not a real observation.")],
        done="the demo script has nothing left to try",
    ),
]


def parse_script(raw: object) -> list[RoundScript]:
    """The adapter's `script` config: a JSON list of rounds, or nothing for the built-in script."""
    if raw is None or raw == "" or raw == []:
        return DEFAULT_SCRIPT
    try:
        return _SCRIPT.validate_python(json.loads(raw) if isinstance(raw, str) else raw)
    except (ValueError, ValidationError) as exc:
        raise InvalidInput(f"demo_geolocate: the script is not a list of rounds: {exc}") from exc


def fill(value: Any, *, subject: str, last_evidence: str | None) -> Any:
    """`value` with the placeholders of a tool input replaced, at any depth."""
    if isinstance(value, dict):
        return {k: fill(v, subject=subject, last_evidence=last_evidence) for k, v in value.items()}  # pyright: ignore[reportUnknownVariableType]
    if isinstance(value, list):
        return [fill(v, subject=subject, last_evidence=last_evidence) for v in value]  # pyright: ignore[reportUnknownVariableType]
    if value == SUBJECT:
        return subject
    if value == LAST_EVIDENCE:
        if last_evidence is None:
            raise ParseError(f"the script uses {LAST_EVIDENCE}, but the last round's tools captured nothing")
        return last_evidence
    return value
