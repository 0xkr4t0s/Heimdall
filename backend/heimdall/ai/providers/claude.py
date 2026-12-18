"""Anthropic Claude API provider, the default (ADR-0010).

Traffic goes through the configured egress route (06 §2) with a client from `core.egress`; a route
that is down fails closed. The SDK never reads ambient credentials or base URLs: both are passed in.
"""

from __future__ import annotations

import base64
from typing import Literal

import anthropic
import pydantic
from anthropic import AsyncAnthropic, omit
from anthropic.types.beta import BetaContentBlockParam, BetaMessage
from pydantic import BaseModel

from heimdall.ai.guard import check_prompt
from heimdall.ai.images import assert_metadata_free
from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.types import Completion, ModelRefused, Provenance, Structured, Usage, with_usage
from heimdall.core.egress import ResolvedRoute, build_sdk_http_client, ensure_route_up
from heimdall.core.errors import (
    AdapterError,
    InvalidInput,
    NotConfigured,
    ParseError,
    RateLimited,
    SourceUnavailable,
    Timeout,
)

API_URL = "https://api.anthropic.com"
# On a policy decline, re-run the request on Anthropic's recommended fallback model in the same call.
FALLBACK_BETA = "server-side-fallback-2026-07-01"

Effort = Literal["low", "medium", "high", "xhigh", "max"]


class ClaudeProvider:
    name: Literal["anthropic"] = "anthropic"
    hosted = True
    input_chars: int | None = None  # a long context; no case file comes near it
    vision = True

    def __init__(
        self,
        *,
        api_key: str,
        model: str,
        route: ResolvedRoute,
        secrets: frozenset[str],
        effort: Effort = "high",
        max_tokens: int = 16000,
        timeout_s: float = 300.0,
        refusal_fallback: bool = True,
        client: AsyncAnthropic | None = None,
    ) -> None:
        self.model = model
        self._route = route
        self._secrets = secrets
        self._effort: Effort = effort
        self._max_tokens = max_tokens
        self._fallback = refusal_fallback
        self._client = client or AsyncAnthropic(
            api_key=api_key,
            base_url=API_URL,
            http_client=build_sdk_http_client(route, timeout_s=timeout_s),
            max_retries=2,
        )

    async def complete(self, prompt: RenderedPrompt, *, max_tokens: int | None = None) -> Completion:
        await self._preflight(prompt)
        try:
            msg = await self._client.beta.messages.create(
                model=self.model,
                max_tokens=max_tokens or self._max_tokens,
                system=prompt.system or omit,
                messages=[{"role": "user", "content": _content(prompt)}],
                output_config={"effort": self._effort},
                fallbacks="default" if self._fallback else omit,
                betas=[FALLBACK_BETA] if self._fallback else omit,
            )
        except anthropic.APIError as exc:
            raise _map_error(exc) from exc
        _check_stop(msg)
        text = "".join(block.text for block in msg.content if block.type == "text")
        return Completion(text=text, provenance=self._provenance(msg, prompt), usage=_usage(msg))

    async def structured[T: BaseModel](
        self, prompt: RenderedPrompt, schema: type[T], *, max_tokens: int | None = None
    ) -> Structured[T]:
        await self._preflight(prompt)
        try:
            msg = await self._client.beta.messages.parse(
                model=self.model,
                max_tokens=max_tokens or self._max_tokens,
                system=prompt.system or omit,
                messages=[{"role": "user", "content": _content(prompt)}],
                output_config={"effort": self._effort},
                output_format=schema,
                fallbacks="default" if self._fallback else omit,
                betas=[FALLBACK_BETA] if self._fallback else omit,
            )
        except anthropic.APIError as exc:
            raise _map_error(exc) from exc
        except pydantic.ValidationError as exc:
            raise ParseError(f"{prompt.id}: output does not match {schema.__name__}") from exc
        _check_stop(msg)
        if msg.parsed_output is None:
            raise with_usage(ParseError(f"{prompt.id}: no structured output in the response"), _usage(msg))
        return Structured(data=msg.parsed_output, provenance=self._provenance(msg, prompt), usage=_usage(msg))

    async def embed(self, texts: list[str]) -> list[list[float]]:
        raise NotConfigured("embeddings run on the local model (ADR-0010)")

    async def aclose(self) -> None:
        await self._client.close()

    async def _preflight(self, prompt: RenderedPrompt) -> None:
        check_prompt(prompt, self._secrets)
        await ensure_route_up(self._route)

    def _provenance(self, msg: BetaMessage, prompt: RenderedPrompt) -> Provenance:
        # After a server-side fallback the top-level model names the model that answered.
        return Provenance(provider=self.name, model=msg.model or self.model, prompt=prompt.id)


def _content(prompt: RenderedPrompt) -> str | list[BetaContentBlockParam]:
    """The user turn: plain text, or each image (labelled) followed by the text (AI-008)."""
    if not prompt.images:
        return prompt.user
    blocks: list[BetaContentBlockParam] = []
    for image in prompt.images:
        assert_metadata_free(image.data)
        blocks.append({"type": "text", "text": f"Image: {image.label}"})
        blocks.append(
            {
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": image.media_type,
                    "data": base64.b64encode(image.data).decode("ascii"),
                },
            }
        )
    blocks.append({"type": "text", "text": prompt.user})
    return blocks


def _check_stop(msg: BetaMessage) -> None:
    if msg.stop_reason == "refusal":
        category = msg.stop_details.category if msg.stop_details else None
        raise with_usage(
            ModelRefused(f"the model declined the request ({category or 'no category'})"), _usage(msg)
        )
    if msg.stop_reason == "max_tokens":
        raise with_usage(ParseError("the output hit max_tokens before it was complete"), _usage(msg))


def _usage(msg: BetaMessage) -> Usage:
    """Everything billed as input: cache writes and reads are counted apart by the API."""
    u = msg.usage
    cached = (u.cache_creation_input_tokens or 0) + (u.cache_read_input_tokens or 0)
    return Usage(input_tokens=u.input_tokens + cached, output_tokens=u.output_tokens)


def _map_error(exc: anthropic.APIError) -> AdapterError:
    """SDK errors to the job layer's retry classes (04 §3). The SDK has already retried twice."""
    if isinstance(exc, anthropic.APITimeoutError):
        return Timeout("Claude API timed out")
    if isinstance(exc, anthropic.APIConnectionError):
        return SourceUnavailable("Claude API unreachable")
    if isinstance(exc, anthropic.RateLimitError):
        retry_after = exc.response.headers.get("retry-after")
        try:
            seconds = float(retry_after) if retry_after else None
        except ValueError:
            seconds = None
        return RateLimited("Claude API rate limit", retry_after=seconds)
    if isinstance(exc, anthropic.AuthenticationError | anthropic.PermissionDeniedError):
        return NotConfigured("the Anthropic API key was rejected")
    if isinstance(exc, anthropic.APIStatusError):
        if exc.status_code >= 500:
            return SourceUnavailable(f"Claude API error {exc.status_code}")
        return InvalidInput(f"Claude API refused the request ({exc.status_code})")
    return SourceUnavailable("Claude API error")
