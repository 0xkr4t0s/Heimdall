"""AI provider status for Settings (AI-006). Reports what is configured; never a key's value (NFR-008)."""

from __future__ import annotations

from fastapi import APIRouter
from pydantic import BaseModel

from heimdall.ai.policy import DEFAULT_POLICY, LLM_POLICIES
from heimdall.api.deps import RequireOperator, State

router = APIRouter(tags=["ai"], dependencies=[RequireOperator])


class HostedProviderStatus(BaseModel):
    configured: bool
    api_key_set: bool
    model: str
    effort: str
    route: str
    route_known: bool


class LocalProviderStatus(BaseModel):
    configured: bool
    url_set: bool
    model: str
    embed_model: str


class AiStatus(BaseModel):
    hosted: HostedProviderStatus
    local: LocalProviderStatus
    policies: list[str]
    default_policy: str


@router.get("/ai/status", response_model=AiStatus)
async def get_ai_status(state: State) -> AiStatus:
    """Which LLM providers are configured (ADR-0010). Nothing is contacted."""
    ai = state.settings.ai
    key_set = bool(ai.anthropic_api_key and ai.anthropic_api_key.get_secret_value())
    route_known = ai.route in state.settings.egress_routes
    return AiStatus(
        hosted=HostedProviderStatus(
            configured=key_set and route_known,
            api_key_set=key_set,
            model=ai.model,
            effort=ai.effort,
            route=ai.route,
            route_known=route_known,
        ),
        local=LocalProviderStatus(
            configured=bool(ai.ollama_url),
            url_set=bool(ai.ollama_url),
            model=ai.ollama_model,
            embed_model=ai.ollama_embed_model,
        ),
        policies=list(LLM_POLICIES),
        default_policy=DEFAULT_POLICY,
    )
