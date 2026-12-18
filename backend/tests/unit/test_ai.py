"""LLM provider layer (ADR-0010, AI-006): prompts, the secret guard, per-case policy, both providers.

No network: the Claude provider runs against an httpx2 mock transport, Ollama against httpx's.
"""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
from typing import Any

import httpx
import httpx2
import pytest
from anthropic import AsyncAnthropic
from pydantic import BaseModel, SecretStr

from heimdall.ai import prompts
from heimdall.ai.guard import check_prompt, secret_values
from heimdall.ai.policy import LLM_POLICIES, AiDisabled, Providers, build_providers
from heimdall.ai.prompts import PromptError, RenderedPrompt
from heimdall.ai.providers.claude import FALLBACK_BETA, ClaudeProvider
from heimdall.ai.providers.ollama import OllamaProvider
from heimdall.ai.testing import FakeProvider
from heimdall.ai.types import ModelRefused
from heimdall.cases.models import LLM_POLICIES as CASE_LLM_POLICIES
from heimdall.core.config import AiSettings, EgressRoute, Settings
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import (
    InvalidInput,
    NotConfigured,
    ParseError,
    RateLimited,
    SourceUnavailable,
)

PROMPT = RenderedPrompt(id="test.v1", system="Be brief.", user="Say hi.")


class Person(BaseModel):
    name: str
    age: int


# ---------- prompts ----------


def _write(directory: Path, name: str, text: str) -> None:
    (directory / name).write_text(text, encoding="utf-8")


def test_prompt_latest_version_and_render(tmp_path: Path) -> None:
    _write(tmp_path, "greet.v1.md", "=== user ===\nHello {{who}}")
    _write(
        tmp_path,
        "greet.v2.md",
        "notes\n=== system ===\nYou greet.\n=== user ===\nHi {{ who }}, about {{topic}}",
    )
    _write(tmp_path, "greeting.v9.md", "=== user ===\nother prompt")
    assert prompts.versions("greet", tmp_path) == [1, 2]

    latest = prompts.load("greet", directory=tmp_path)
    assert latest.id == "greet.v2" and latest.system == "You greet." and latest.variables == {"who", "topic"}
    rendered = prompts.render(latest, who="{{topic}}", topic="cats")
    assert rendered.id == "greet.v2"
    assert rendered.user == "Hi {{topic}}, about cats"  # values are never expanded again

    old = prompts.load("greet", 1, directory=tmp_path)
    assert old.system == "" and prompts.render(old, who="x").user == "Hello x"


def test_prompt_errors(tmp_path: Path) -> None:
    _write(tmp_path, "a.v1.md", "=== user ===\n{{x}}")
    _write(tmp_path, "nouser.v1.md", "=== system ===\nonly a system part")
    with pytest.raises(PromptError, match="no prompt"):
        prompts.load("missing", directory=tmp_path)
    with pytest.raises(PromptError, match="no version 3"):
        prompts.load("a", 3, directory=tmp_path)
    with pytest.raises(PromptError, match="user"):
        prompts.load("nouser", directory=tmp_path)
    a = prompts.load("a", directory=tmp_path)
    with pytest.raises(PromptError, match="missing x"):
        prompts.render(a)
    with pytest.raises(PromptError, match="unexpected y"):
        prompts.render(a, x="1", y="2")


def test_shipped_prompts_load() -> None:
    for path in prompts.PROMPTS_DIR.glob("*.md"):
        name, version = path.name.removesuffix(".md").rsplit(".v", 1)
        assert prompts.load(name, int(version)).user


def test_ai001_extract_prompt_offers_what_ai_extract_keeps() -> None:
    from heimdall.adapters.ai_extract.parse import SCHEMATA
    from heimdall.graph.model import model

    prompt = prompts.load("extract_entities", 1)
    assert prompt.variables == {"source", "text"}
    for name, links in SCHEMATA.items():
        schema = model.get(name)
        assert schema is not None and name in prompt.system
        for link in links:
            prop = schema.get(link)
            assert prop is not None and prop.type.name == "entity", (name, link)


# ---------- secret guard (06 §7) ----------


def test_secret_values_and_guard() -> None:
    settings = Settings(ai=AiSettings(anthropic_api_key=SecretStr("sk-ant-very-secret")))
    settings.egress_routes = {
        "direct": EgressRoute(),
        "vpn": EgressRoute(proxy="http://user:proxy-pass-123@gluetun:8888"),
    }
    env = {
        "HEIMDALL_ADAPTER__SHODAN__API_KEY": "shodan-key-0000",
        "HEIMDALL_LOG_LEVEL": "DEBUGGING",
        "PATH": "/x",
    }
    secrets = secret_values(settings, env)
    assert {"sk-ant-very-secret", "proxy-pass-123", "shodan-key-0000"} <= secrets
    assert "DEBUGGING" not in secrets and "/x" not in secrets
    assert "heimdall_app" in secrets  # the default database URL's password

    check_prompt(PROMPT, secrets)
    leaked = RenderedPrompt(id="t.v1", system="", user="note: key is shodan-key-0000")
    with pytest.raises(InvalidInput) as err:
        check_prompt(leaked, secrets)
    assert "shodan-key-0000" not in str(err.value)


# ---------- per-case policy ----------


def test_policy_values_match_the_case_column() -> None:
    assert LLM_POLICIES == CASE_LLM_POLICIES


async def test_policy_is_strict() -> None:
    hosted, local = FakeProvider(), FakeProvider(name="ollama", hosted=False)
    both = Providers(hosted=hosted, local=local)
    assert both.for_policy("hosted") is hosted
    assert both.for_policy("local_only") is local
    assert both.embedder_for("hosted") is local  # embeddings always run locally
    for policy in ("disabled", "default", ""):
        with pytest.raises(AiDisabled):
            both.for_policy(policy)
        with pytest.raises(AiDisabled):
            both.embedder_for(policy)

    hosted_only = Providers(hosted=hosted)
    with pytest.raises(NotConfigured, match="local-only"):
        hosted_only.for_policy("local_only")  # never falls back to the hosted API
    with pytest.raises(NotConfigured):
        Providers(local=local).for_policy("hosted")

    await both.aclose()
    assert hosted.closed and local.closed


async def test_build_providers_from_settings(monkeypatch: pytest.MonkeyPatch) -> None:
    # Cloud sessions set the key in the environment; Settings() would pick it up.
    monkeypatch.delenv("HEIMDALL_AI__ANTHROPIC_API_KEY", raising=False)
    assert build_providers(Settings(), {}) == Providers()
    providers = build_providers(
        Settings(ai=AiSettings(anthropic_api_key=SecretStr("sk-ant-x"), ollama_url="http://ollama:11434")), {}
    )
    assert isinstance(providers.hosted, ClaudeProvider) and providers.hosted.model == "claude-opus-5-5"
    assert isinstance(providers.local, OllamaProvider)
    await providers.aclose()
    with pytest.raises(NotConfigured):  # an unknown egress route is a config error, not a direct fallback
        build_providers(Settings(ai=AiSettings(anthropic_api_key=SecretStr("sk-ant-x"), route="vpn")), {})


async def test_nfr008_a_key_from_settings_wins_and_is_guarded() -> None:
    settings = Settings(ai=AiSettings(anthropic_api_key=SecretStr("sk-ant-from-env")))
    stored = "sk-ant-from-settings-1234"
    providers = build_providers(settings, {}, anthropic_api_key=stored)
    assert isinstance(providers.hosted, ClaudeProvider)
    assert providers.hosted._client.api_key == stored  # pyright: ignore[reportPrivateUsage]
    with pytest.raises(InvalidInput):  # the stored key is one of the secrets no prompt may carry
        check_prompt(RenderedPrompt("p.v1", "", f"note: {stored}"), providers.hosted._secrets)  # pyright: ignore[reportPrivateUsage]
    await providers.aclose()

    # A stored key that can't be decrypted fails closed: no fallback to the environment's key.
    broken = build_providers(settings, {}, hosted_problem="the stored key can't be decrypted")
    assert broken.hosted is None
    with pytest.raises(NotConfigured, match="can't be decrypted"):
        broken.for_policy("hosted")


async def test_fake_provider_structured() -> None:
    fake = FakeProvider(replies=['{"name": "Ada", "age": 36}'])
    out = await fake.structured(PROMPT, Person)
    assert out.data == Person(name="Ada", age=36) and out.provenance.prompt == "test.v1"


# ---------- Claude ----------


def _message(content: list[dict[str, Any]], stop: str = "end_turn", **extra: Any) -> dict[str, Any]:
    return {
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-opus-5-5",
        "content": content,
        "stop_reason": stop,
        "stop_sequence": None,
        "usage": {"input_tokens": 12, "output_tokens": 3},
        **extra,
    }


def _claude(
    handler: Callable[[httpx2.Request], httpx2.Response], *, secrets: frozenset[str] = frozenset(), **kw: Any
) -> tuple[ClaudeProvider, list[httpx2.Request]]:
    seen: list[httpx2.Request] = []

    def record(request: httpx2.Request) -> httpx2.Response:
        seen.append(request)
        return handler(request)

    client = AsyncAnthropic(
        api_key="sk-ant-test",
        base_url="https://api.anthropic.com",
        http_client=httpx2.AsyncClient(transport=httpx2.MockTransport(record)),
        max_retries=0,
    )
    provider = ClaudeProvider(
        api_key="sk-ant-test",
        model="claude-opus-5-5",
        route=ResolvedRoute(label="direct", proxy=None),
        secrets=secrets,
        client=client,
        **kw,
    )
    return provider, seen


async def test_claude_complete_sends_policy_settings_and_records_provenance() -> None:
    provider, seen = _claude(lambda _r: httpx2.Response(200, json=_message([{"type": "text", "text": "hi"}])))
    out = await provider.complete(PROMPT)
    assert out.text == "hi"
    assert out.provenance.as_dict() == {
        "provider": "anthropic",
        "model": "claude-opus-5-5",
        "prompt": "test.v1",
    }
    assert out.usage.input_tokens == 12

    (request,) = seen
    body = json.loads(request.content)
    assert body["model"] == "claude-opus-5-5" and body["system"] == "Be brief."
    assert body["messages"] == [{"role": "user", "content": "Say hi."}]
    assert body["output_config"] == {"effort": "high"}
    assert body["fallbacks"] == "default" and FALLBACK_BETA in request.headers["anthropic-beta"]
    assert request.headers["x-api-key"] == "sk-ant-test"


async def test_claude_records_the_model_that_answered_after_a_fallback() -> None:
    reply = _message([{"type": "text", "text": "ok"}]) | {"model": "claude-opus-4-8"}
    provider, _ = _claude(lambda _r: httpx2.Response(200, json=reply))
    assert (await provider.complete(PROMPT)).provenance.model == "claude-opus-4-8"


async def test_claude_without_fallback() -> None:
    provider, seen = _claude(
        lambda _r: httpx2.Response(200, json=_message([{"type": "text", "text": "x"}])),
        refusal_fallback=False,
    )
    await provider.complete(PROMPT)
    body = json.loads(seen[0].content)
    assert "fallbacks" not in body and "anthropic-beta" not in seen[0].headers


async def test_claude_structured() -> None:
    reply = _message([{"type": "text", "text": '{"name": "Ada", "age": 36}'}])
    provider, seen = _claude(lambda _r: httpx2.Response(200, json=reply))
    out = await provider.structured(PROMPT, Person)
    assert out.data == Person(name="Ada", age=36)
    fmt = json.loads(seen[0].content)["output_config"]["format"]
    assert fmt["type"] == "json_schema" and set(fmt["schema"]["properties"]) == {"name", "age"}


async def test_claude_structured_invalid_output() -> None:
    reply = _message([{"type": "text", "text": '{"name": "Ada"}'}])
    provider, _ = _claude(lambda _r: httpx2.Response(200, json=reply))
    with pytest.raises(ParseError):
        await provider.structured(PROMPT, Person)


async def test_claude_refusal_and_truncation() -> None:
    refusal = _message(
        [], stop="refusal", stop_details={"type": "refusal", "category": "cyber", "explanation": ""}
    )
    provider, _ = _claude(lambda _r: httpx2.Response(200, json=refusal))
    with pytest.raises(ModelRefused, match="cyber"):
        await provider.complete(PROMPT)
    provider, _ = _claude(
        lambda _r: httpx2.Response(200, json=_message([{"type": "text", "text": "par"}], stop="max_tokens"))
    )
    with pytest.raises(ParseError, match="max_tokens"):
        await provider.complete(PROMPT)


@pytest.mark.parametrize(
    ("status", "headers", "error"),
    [
        (429, {"retry-after": "7"}, RateLimited),
        (401, {}, NotConfigured),
        (400, {}, InvalidInput),
        (529, {}, SourceUnavailable),
    ],
)
async def test_claude_errors_map_to_retry_classes(
    status: int, headers: dict[str, str], error: type[Exception]
) -> None:
    body = {"type": "error", "error": {"type": "x", "message": "nope"}}
    provider, _ = _claude(lambda _r: httpx2.Response(status, json=body, headers=headers))
    with pytest.raises(error) as caught:
        await provider.complete(PROMPT)
    if isinstance(caught.value, RateLimited):
        assert caught.value.retry_after == 7.0


async def test_claude_connection_error() -> None:
    def fail(request: httpx2.Request) -> httpx2.Response:
        raise httpx2.ConnectError("refused", request=request)

    provider, _ = _claude(fail)
    with pytest.raises(SourceUnavailable):
        await provider.complete(PROMPT)


async def test_claude_refuses_prompts_with_secrets_before_sending() -> None:
    provider, seen = _claude(lambda _r: httpx2.Response(200), secrets=frozenset({"hunter2-secret"}))
    with pytest.raises(InvalidInput):
        await provider.complete(RenderedPrompt(id="t.v1", system="", user="pw hunter2-secret"))
    assert seen == []


async def test_claude_fails_closed_when_the_route_is_down() -> None:
    provider, seen = _claude(lambda _r: httpx2.Response(200))
    provider._route = ResolvedRoute(label="vpn", proxy="http://127.0.0.1:1")  # nothing listens there
    with pytest.raises(SourceUnavailable, match="vpn"):
        await provider.complete(PROMPT)
    assert seen == []
    with pytest.raises(NotConfigured):
        await provider.embed(["x"])


# ---------- Ollama ----------


def _ollama(
    handler: Callable[[httpx.Request], httpx.Response], *, secrets: frozenset[str] = frozenset()
) -> tuple[OllamaProvider, list[httpx.Request]]:
    seen: list[httpx.Request] = []

    def record(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        return handler(request)

    provider = OllamaProvider(
        url="http://ollama:11434/",
        model="llama3.1:8b",
        embed_model="nomic-embed-text",
        secrets=secrets,
        client=httpx.AsyncClient(transport=httpx.MockTransport(record)),
    )
    return provider, seen


def _chat(content: str, **extra: Any) -> dict[str, Any]:
    return {
        "model": "llama3.1:8b",
        "message": {"role": "assistant", "content": content},
        "done": True,
        "done_reason": "stop",
        "prompt_eval_count": 20,
        "eval_count": 4,
    } | extra


async def test_ollama_complete() -> None:
    provider, seen = _ollama(lambda _r: httpx.Response(200, json=_chat("hello")))
    out = await provider.complete(PROMPT)
    assert out.text == "hello" and out.usage.output_tokens == 4
    assert out.provenance.as_dict() == {"provider": "ollama", "model": "llama3.1:8b", "prompt": "test.v1"}
    (request,) = seen
    assert str(request.url) == "http://ollama:11434/api/chat"
    body = json.loads(request.content)
    assert body["stream"] is False and "format" not in body
    assert body["messages"] == [
        {"role": "system", "content": "Be brief."},
        {"role": "user", "content": "Say hi."},
    ]


async def test_ollama_structured_and_embed() -> None:
    def handler(request: httpx.Request) -> httpx.Response:
        if request.url.path == "/api/embed":
            return httpx.Response(200, json={"embeddings": [[0.1, 0.2], [0.3, 0.4]]})
        return httpx.Response(200, json=_chat('{"name": "Ada", "age": 36}'))

    provider, seen = _ollama(handler)
    assert (await provider.structured(PROMPT, Person)).data == Person(name="Ada", age=36)
    assert json.loads(seen[0].content)["format"]["properties"].keys() == {"name", "age"}
    assert await provider.embed(["a", "b"]) == [[0.1, 0.2], [0.3, 0.4]]
    assert json.loads(seen[1].content) == {"model": "nomic-embed-text", "input": ["a", "b"]}
    assert await provider.embed([]) == []


async def test_ollama_errors() -> None:
    provider, _ = _ollama(lambda _r: httpx.Response(404, json={"error": "model not found"}))
    with pytest.raises(NotConfigured, match="pull"):
        await provider.complete(PROMPT)
    provider, _ = _ollama(lambda _r: httpx.Response(200, json=_chat("{}", done_reason="length")))
    with pytest.raises(ParseError, match="max_tokens"):
        await provider.complete(PROMPT)
    provider, _ = _ollama(lambda _r: httpx.Response(200, json=_chat('{"name": 1}')))
    with pytest.raises(ParseError):
        await provider.structured(PROMPT, Person)

    def down(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("refused", request=request)

    provider, _ = _ollama(down)
    with pytest.raises(SourceUnavailable):
        await provider.complete(PROMPT)
    provider, seen = _ollama(lambda _r: httpx.Response(200), secrets=frozenset({"hunter2-secret"}))
    with pytest.raises(InvalidInput):
        await provider.complete(RenderedPrompt(id="t.v1", system="hunter2-secret", user="x"))
    assert seen == []


async def test_ollama_sends_its_context_size_and_refuses_prompts_that_would_be_cut() -> None:
    provider, seen = _ollama(lambda _r: httpx.Response(200, json=_chat("hello")))
    await provider.complete(PROMPT)
    assert json.loads(seen[0].content)["options"]["num_ctx"] == 32768
    assert provider.input_chars == (32768 - 16000) * 3
    small = OllamaProvider(
        url="http://ollama:11434/",
        model="llama3.1:8b",
        embed_model="nomic-embed-text",
        secrets=frozenset(),
        max_tokens=100,
        num_ctx=105,  # room for 15 characters of prompt
        client=httpx.AsyncClient(transport=httpx.MockTransport(lambda _r: httpx.Response(500))),
    )
    with pytest.raises(InvalidInput, match="OLLAMA_NUM_CTX"):
        await small.complete(PROMPT)  # "Be brief." + "Say hi." is 16; nothing is sent
