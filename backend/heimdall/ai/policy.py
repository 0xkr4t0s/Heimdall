"""Per-case LLM policy (ADR-0010, AI-006), applied strictly.

- `hosted` (default): the Anthropic Claude API.
- `local_only`: only the local model. If none is configured the task fails; it never falls back
  to the hosted API.
- `disabled`: no AI at all for the case.

Embeddings always run locally (ADR-0010), and not at all for `disabled` cases.

The Anthropic key entered in Settings (core.vault, ADR-0028) wins over HEIMDALL_AI__ANTHROPIC_API_KEY.
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
from typing import Literal, get_args

from heimdall.ai.guard import secret_values
from heimdall.ai.providers.base import LlmProvider
from heimdall.ai.providers.claude import ClaudeProvider
from heimdall.ai.providers.ollama import OllamaProvider
from heimdall.core import vault
from heimdall.core.config import Settings
from heimdall.core.db import Database
from heimdall.core.egress import route_for
from heimdall.core.errors import AdapterError, NotConfigured

LlmPolicy = Literal["hosted", "local_only", "disabled"]
LLM_POLICIES: tuple[str, ...] = get_args(LlmPolicy)
DEFAULT_POLICY: LlmPolicy = "hosted"


class AiDisabled(AdapterError):
    """The case's policy forbids this AI call. Not retried."""


@dataclass
class Providers:
    hosted: LlmProvider | None = None
    local: LlmProvider | None = None
    hosted_problem: str | None = None  # why there is no hosted provider, when it isn't just a missing key
    hosted_key_source: Literal["settings", "environment"] | None = None

    def for_policy(self, policy: str) -> LlmProvider:
        if policy == "hosted":
            if self.hosted is None:
                raise NotConfigured(
                    self.hosted_problem
                    or "no Anthropic API key is set (in Settings, or HEIMDALL_AI__ANTHROPIC_API_KEY); "
                    "set one, or switch the case to local_only"
                )
            return self.hosted
        if policy == "local_only":
            if self.local is None:
                raise NotConfigured(
                    "this case is local-only and no local model is set (HEIMDALL_AI__OLLAMA_URL)"
                )
            return self.local
        # "disabled", and anything unknown: fail closed.
        raise AiDisabled("AI is turned off for this case")

    def embedder_for(self, policy: str) -> LlmProvider:
        if policy not in ("hosted", "local_only"):
            raise AiDisabled("AI is turned off for this case")
        if self.local is None:
            raise NotConfigured("embeddings need the local model (HEIMDALL_AI__OLLAMA_URL)")
        return self.local

    async def aclose(self) -> None:
        for provider in (self.hosted, self.local):
            if provider is not None:
                await provider.aclose()


def build_providers(
    settings: Settings,
    environ: Mapping[str, str] | None = None,
    *,
    anthropic_api_key: str | None = None,
    hosted_problem: str | None = None,
) -> Providers:
    """The providers this deployment has configured. Nothing is contacted here.

    `anthropic_api_key` is the key stored in Settings (`load_providers`); without it the
    environment's is used.
    """
    ai = settings.ai
    secrets = secret_values(settings, environ)
    source: Literal["settings", "environment"] | None = None
    if anthropic_api_key:
        secrets |= {anthropic_api_key}
        source = "settings"
    elif ai.anthropic_api_key is not None and not hosted_problem:
        anthropic_api_key = ai.anthropic_api_key.get_secret_value()
        source = "environment" if anthropic_api_key else None
    hosted: LlmProvider | None = None
    if anthropic_api_key:
        hosted = ClaudeProvider(
            api_key=anthropic_api_key,
            model=ai.model,
            route=route_for(settings, ai.route),
            secrets=secrets,
            effort=ai.effort,
            max_tokens=ai.max_tokens,
            timeout_s=ai.timeout_s,
            refusal_fallback=ai.refusal_fallback,
        )
    local: LlmProvider | None = None
    if ai.ollama_url:
        local = OllamaProvider(
            url=ai.ollama_url,
            model=ai.ollama_model,
            embed_model=ai.ollama_embed_model,
            vision_model=ai.ollama_vision_model,
            secrets=secrets,
            max_tokens=ai.max_tokens,
            num_ctx=ai.ollama_num_ctx,
            timeout_s=ai.ollama_timeout_s,
        )
    return Providers(
        hosted=hosted,
        local=local,
        hosted_problem=hosted_problem,
        hosted_key_source=source if hosted is not None else None,
    )


async def load_providers(
    db: Database, settings: Settings, environ: Mapping[str, str] | None = None
) -> Providers:
    """`build_providers` with the key stored in Settings, if there is one. A stored key that can't be
    decrypted leaves the hosted provider out (fail closed) rather than quietly using another key."""
    try:
        async with db.session() as s:
            stored = await vault.get(s, settings.secrets_key, vault.ANTHROPIC_API_KEY)
    except vault.VaultError as exc:
        return build_providers(settings, environ, hosted_problem=str(exc))
    return build_providers(settings, environ, anthropic_api_key=stored)
