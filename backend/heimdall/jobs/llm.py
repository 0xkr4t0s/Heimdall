"""`ctx.llm` for `ai` adapters (ADR-0022): the case's LLM, chosen by its `llm_policy` (ADR-0010).

The policy is read when the run first asks for the model, so a case switched to `local_only` or
`disabled` before the run starts is honoured. Each call takes one of the adapter's rate-limit tokens.
"""

from __future__ import annotations

from collections.abc import Callable

from pydantic import BaseModel

from heimdall.adapters.base import LlmReply, RateGate
from heimdall.ai import prompts
from heimdall.ai.policy import Providers
from heimdall.ai.providers.base import LlmProvider
from heimdall.cases.models import Case
from heimdall.core.db import Database
from heimdall.core.errors import InvalidInput


class WorkerLlm:
    def __init__(
        self, *, db: Database, case_id: str, rate: RateGate, providers: Callable[[], Providers]
    ) -> None:
        self._db = db
        self._case_id = case_id
        self._rate = rate
        self._make = providers
        self._providers: Providers | None = None
        self._provider: LlmProvider | None = None

    async def _get(self) -> LlmProvider:
        if self._provider is None:
            async with self._db.session() as s:
                case = await s.get(Case, self._case_id)
            policy = case.llm_policy if case is not None else "disabled"
            self._providers = self._providers or self._make()
            self._provider = self._providers.for_policy(policy)  # fails closed (ADR-0010)
        return self._provider

    async def hosted(self) -> bool:
        return (await self._get()).hosted

    async def structured[T: BaseModel](
        self, prompt: str, schema: type[T], /, *, version: int | None = None, **values: str
    ) -> LlmReply[T]:
        provider = await self._get()
        try:
            rendered = prompts.render(prompts.load(prompt, version), **values)
        except prompts.PromptError as exc:
            raise InvalidInput(str(exc)) from exc
        await self._rate.acquire()
        out = await provider.structured(rendered, schema)
        return LlmReply(data=out.data, provenance=out.provenance.as_dict())

    async def aclose(self) -> None:
        if self._providers is not None:
            await self._providers.aclose()
