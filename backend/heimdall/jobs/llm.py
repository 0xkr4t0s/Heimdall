"""`ctx.llm` for `ai` adapters (ADR-0024): the case's LLM, chosen by its `llm_policy` (ADR-0010).

The policy is read again right before every call, so switching a case to `local_only` or `disabled`
stops a running extraction before its next chunk leaves (ADR-0010: strict, fail closed). A run never
moves to another provider part way: if the policy no longer allows the one it started on, it fails.
Each call takes one of the adapter's rate-limit tokens.

Every call is a row of the spend ledger (AI-011, `heimdall.ai.ledger`), written before the provider
is called: a hosted call that would cross a cap is refused there (`SpendCapReached`), and the row is
settled with the provider's token counts after.
"""

from __future__ import annotations

from collections.abc import Awaitable, Callable, Sequence

from pydantic import BaseModel
from sqlalchemy import select

from heimdall.adapters.base import LlmImage, LlmReply, RateGate
from heimdall.ai import ledger, prompts
from heimdall.ai.images import prepare_image
from heimdall.ai.policy import AiDisabled, Providers
from heimdall.ai.providers.base import LlmProvider
from heimdall.ai.types import ModelRefused, Usage
from heimdall.cases.models import Case
from heimdall.core.config import AiSettings
from heimdall.core.db import Database
from heimdall.core.errors import AdapterError, InvalidInput, NotConfigured, ParseError


class WorkerLlm:
    def __init__(
        self,
        *,
        db: Database,
        case_id: str,
        rate: RateGate,
        providers: Callable[[], Awaitable[Providers]],
        adapter: str = "",
        job_id: str | None = None,
        run_id: str | None = None,
        settings: AiSettings | None = None,
    ) -> None:
        self._db = db
        self._case_id = case_id
        self._adapter = adapter
        self._job_id = job_id
        self._run_id = run_id
        self._ai = settings or AiSettings()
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
        call = ledger.Call(
            case_id=self._case_id,
            job_id=self._job_id,
            run_id=self._run_id,
            adapter=self._adapter,
            provider=provider.name,
            model=provider.model,
            hosted=provider.hosted,
        )
        # Committed before anything is sent: refused here when a cap would be crossed (AI-011).
        async with self._db.session() as s, s.begin():
            row_id = await ledger.reserve(s, self._ai, call, rendered)
        try:
            out = await provider.structured(rendered, schema)
        except AdapterError as exc:
            await self._after_error(row_id, exc)
            raise
        async with self._db.session() as s, s.begin():
            await ledger.settle(s, self._ai, row_id, model=out.provenance.model, usage=out.usage)
        return LlmReply(
            data=out.data,
            provenance=out.provenance.as_dict(),
            input_tokens=out.usage.input_tokens,
            output_tokens=out.usage.output_tokens,
        )

    async def _after_error(self, row_id: int, exc: AdapterError) -> None:
        """A reply that was refused, cut off or unreadable was still paid for: it stays in the ledger,
        with the provider's numbers when the error carries them and the estimate otherwise. A call
        that never reached the model (route down, timeout, rejected key) is taken back out."""
        usage = getattr(exc, "usage", None)
        async with self._db.session() as s, s.begin():
            if isinstance(usage, Usage) or isinstance(exc, ParseError | ModelRefused):
                await ledger.settle(s, self._ai, row_id, usage=usage if isinstance(usage, Usage) else None)
            else:
                await ledger.release(s, row_id)

    async def aclose(self) -> None:
        if self._providers is not None:
            await self._providers.aclose()
