"""What every provider returns: the output plus its provenance (AI-002)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from pydantic import BaseModel

from heimdall.core.errors import AdapterError

ProviderName = Literal["anthropic", "ollama"]


class ModelRefused(AdapterError):
    """The model declined the request (Claude's `refusal` stop reason). Not retried."""


def with_usage[E: AdapterError](exc: E, usage: Usage) -> E:
    """Mark an error raised after the model answered with what the answer cost, so the spend ledger
    (AI-011) counts a refused or cut-off reply too."""
    setattr(exc, "usage", usage)  # noqa: B010  (AdapterError has no such field; the ledger reads it)
    return exc


@dataclass(frozen=True)
class Provenance:
    """Stored with every AI output so the UI can say which model and prompt produced it."""

    provider: ProviderName
    model: str  # the model that actually answered (after any server-side fallback)
    prompt: str  # prompt id with version, e.g. "extract_entities.v1"

    def as_dict(self) -> dict[str, str]:
        return {"provider": self.provider, "model": self.model, "prompt": self.prompt}


@dataclass(frozen=True)
class Usage:
    input_tokens: int | None = None
    output_tokens: int | None = None


@dataclass(frozen=True)
class Completion:
    text: str
    provenance: Provenance
    usage: Usage = Usage()


@dataclass(frozen=True)
class Structured[T: BaseModel]:
    data: T
    provenance: Provenance
    usage: Usage = Usage()
