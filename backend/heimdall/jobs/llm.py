"""`ctx.llm` for `ai` adapters (ADR-0024): the case's LLM, chosen by its `llm_policy` (ADR-0010).

The policy is read again right before every call, so switching a case to `local_only` or `disabled`
stops a running extraction before its next chunk leaves (ADR-0010: strict, fail closed). A run never
moves to another provider part way: if the policy no longer allows the one it started on, it fails.
Each call takes one of the adapter's rate-limit tokens.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence

from pydantic import BaseModel
from sqlalchemy import select

from heimdall.adapters.base import LlmImage, LlmReply, RateGate
from heimdall.ai import prompts
from heimdall.ai.images import prepare_image
from heimdall.ai.policy import AiDisabled, Providers
from heimdall.ai.providers.base import LlmProvider
from heimdall.cases.models import Case
from heimdall.core.db import Database
from heimdall.core.errors import InvalidInput, NotConfigured


class WorkerLlm:
    def __init__(
        self, *, db: Database, case_id: str, rate: RateGate, providers: Callable[[], Awaitable[Providers]]
    ) -> None:
        self._db = db
        self._case_id = case_id
        self._rate = rate
        self._make = providers
        self._providers: Providers | None = None
        self._provider: LlmProvider | None = None

    async def _get(self) -> LlmProvider:
        async with self._db.session() as s:
            policy = await s.scalar(select(Case.llm_policy).where(Case.id == self._case_id))
        self._providers = self._providers or await self._make()
        provider = self._providers.for_policy(policy or "disabled")  # fails closed (ADR-0010)
        if self._provider is not None and provider is not self._provider:
            raise AiDisabled("the case's LLM policy changed during this run; nothing more was sent")
        self._provider = provider
        return provider

    async def input_chars(self) -> int | None:
        return (await self._get()).input_chars

    async def hosted(self) -> bool:
        return (await self._get()).hosted

    async def vision(self) -> bool:
        return (await self._get()).vision

    async def structured[T: BaseModel](
        self,
        prompt: str,
        schema: type[T],
        images: Sequence[LlmImage] = (),
        /,
        *,
        version: int | None = None,
        **values: str,
    ) -> LlmReply[T]:
        try:
            rendered = prompts.render(prompts.load(prompt, version), **values)
        except prompts.PromptError as exc:
            raise InvalidInput(str(exc)) from exc
        # Re-encoded before anything else, so an undecodable picture fails without spending a token.
        rendered = rendered.with_images([prepare_image(i.data, label=i.label) for i in images])
        await self._rate.acquire()
        provider = await self._get()  # after the wait for a token, right before anything is sent
        if rendered.images and not provider.vision:
            raise NotConfigured(f"the case's model ({provider.model}) can't take images")
        out = await provider.structured(rendered, schema)
        return LlmReply(data=out.data, provenance=out.provenance.as_dict())

    async def aclose(self) -> None:
        if self._providers is not None:
            await self._providers.aclose()
