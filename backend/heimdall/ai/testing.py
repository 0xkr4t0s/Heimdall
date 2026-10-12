"""A scripted provider for tests: no network, records what it was asked."""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Literal

from pydantic import BaseModel

from heimdall.ai.guard import check_prompt
from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.types import Completion, Provenance, Structured


@dataclass
class FakeProvider:
    name: Literal["anthropic", "ollama"] = "anthropic"
    model: str = "fake-model"
    hosted: bool = True
    input_chars: int | None = None
    replies: list[str] = field(default_factory=list[str])
    secrets: frozenset[str] = frozenset()
    prompts: list[RenderedPrompt] = field(default_factory=list[RenderedPrompt])
    closed: bool = False

    def _next(self, prompt: RenderedPrompt) -> str:
        check_prompt(prompt, self.secrets)
        self.prompts.append(prompt)
        return self.replies.pop(0)

    def _provenance(self, prompt: RenderedPrompt) -> Provenance:
        return Provenance(provider=self.name, model=self.model, prompt=prompt.id)

    async def complete(self, prompt: RenderedPrompt, *, max_tokens: int | None = None) -> Completion:
        return Completion(text=self._next(prompt), provenance=self._provenance(prompt))

    async def structured[T: BaseModel](
        self, prompt: RenderedPrompt, schema: type[T], *, max_tokens: int | None = None
    ) -> Structured[T]:
        data = schema.model_validate_json(self._next(prompt))
        return Structured(data=data, provenance=self._provenance(prompt))

    async def embed(self, texts: list[str]) -> list[list[float]]:
        return [[float(len(t))] for t in texts]

    async def aclose(self) -> None:
        self.closed = True
