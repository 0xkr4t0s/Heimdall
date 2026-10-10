"""The provider interface every AI task uses (ADR-0010)."""

from __future__ import annotations

from typing import Protocol

from pydantic import BaseModel

from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.types import Completion, ProviderName, Structured


class LlmProvider(Protocol):
    @property
    def name(self) -> ProviderName: ...

    @property
    def model(self) -> str: ...

    @property
    def hosted(self) -> bool:
        """True when prompts leave the operator's hardware."""
        ...

    async def complete(self, prompt: RenderedPrompt, *, max_tokens: int | None = None) -> Completion: ...

    async def structured[T: BaseModel](
        self, prompt: RenderedPrompt, schema: type[T], *, max_tokens: int | None = None
    ) -> Structured[T]:
        """Output constrained to `schema`'s JSON schema and validated against it."""
        ...

    async def embed(self, texts: list[str]) -> list[list[float]]: ...

    async def aclose(self) -> None: ...
