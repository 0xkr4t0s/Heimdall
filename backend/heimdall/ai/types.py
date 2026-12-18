"""What every provider returns: the output plus its provenance (AI-002)."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Literal

from pydantic import BaseModel

from heimdall.core.errors import AdapterError

ProviderName = Literal["anthropic", "ollama"]


class ModelRefused(AdapterError):
    """The model declined the request (Claude's `refusal` stop reason). Not retried."""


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
