"""Ollama provider: a model on the operator's own hardware (ADR-0010).

Used for `local_only` cases and for embeddings. Ollama sits on the internal network, so the client
comes from `core.egress` on a direct route with no proxy.
"""

from __future__ import annotations

import base64
import json
from typing import Any, Literal

import httpx
import pydantic
from pydantic import BaseModel

from heimdall.ai.guard import check_prompt
from heimdall.ai.images import assert_metadata_free
from heimdall.ai.prompts import RenderedPrompt
from heimdall.ai.types import Completion, Provenance, Structured, Usage
from heimdall.core.egress import ResolvedRoute, build_http_client
from heimdall.core.errors import InvalidInput, NotConfigured, ParseError, SourceUnavailable, Timeout

LOCAL_ROUTE = ResolvedRoute(label="local", proxy=None)
CHARS_PER_TOKEN = 3  # cautious: English runs nearer 4, other scripts lower


class OllamaProvider:
    name: Literal["ollama"] = "ollama"
    hosted = False

    def __init__(
        self,
        *,
        url: str,
        model: str,
        embed_model: str,
        secrets: frozenset[str],
        vision_model: str | None = None,
        max_tokens: int = 16000,
        num_ctx: int = 32768,
        timeout_s: float = 600.0,
        client: httpx.AsyncClient | None = None,
    ) -> None:
        self.model = model
        self.embed_model = embed_model
        self.vision_model = vision_model
        self._url = url.rstrip("/")
        self._secrets = secrets
        self._max_tokens = max_tokens
        self._num_ctx = num_ctx
        self._client = client or build_http_client(LOCAL_ROUTE, timeout_s=timeout_s, user_agent="heimdall")

    @property
    def vision(self) -> bool:
        return self.vision_model is not None

    @property
    def input_chars(self) -> int:
        """What the context window leaves for the prompt once the output is reserved."""
        return max(0, self._num_ctx - self._max_tokens) * CHARS_PER_TOKEN

    async def complete(self, prompt: RenderedPrompt, *, max_tokens: int | None = None) -> Completion:
        body = await self._chat(prompt, max_tokens=max_tokens, fmt=None)
        return Completion(
            text=body["message"]["content"], provenance=self._provenance(body, prompt), usage=_usage(body)
        )

    async def structured[T: BaseModel](
        self, prompt: RenderedPrompt, schema: type[T], *, max_tokens: int | None = None
    ) -> Structured[T]:
        body = await self._chat(prompt, max_tokens=max_tokens, fmt=schema.model_json_schema())
        try:
            data = schema.model_validate_json(body["message"]["content"])
        except pydantic.ValidationError as exc:
            raise ParseError(f"{prompt.id}: output does not match {schema.__name__}") from exc
        return Structured(data=data, provenance=self._provenance(body, prompt), usage=_usage(body))

    async def embed(self, texts: list[str]) -> list[list[float]]:
        if not texts:
            return []
        body = await self._post("/api/embed", {"model": self.embed_model, "input": texts}, self.embed_model)
        embeddings: list[list[float]] = body.get("embeddings") or []
        if len(embeddings) != len(texts):
            raise ParseError("Ollama returned the wrong number of embeddings")
        return embeddings

    async def aclose(self) -> None:
        await self._client.aclose()

    async def _chat(
        self, prompt: RenderedPrompt, *, max_tokens: int | None, fmt: dict[str, Any] | None
    ) -> dict[str, Any]:
        check_prompt(prompt, self._secrets)
        size = len(prompt.system) + len(prompt.user)
        if size > self.input_chars:
            # Ollama would cut the prompt silently to fit; refuse instead (ADR-0026).
            raise InvalidInput(
                f"{prompt.id}: the prompt ({size} characters) is longer than the local model's "
                f"context leaves room for ({self.input_chars}); raise HEIMDALL_AI__OLLAMA_NUM_CTX"
            )
        model = self.model
        user: dict[str, Any] = {"role": "user", "content": prompt.user}
        if prompt.images:
            if self.vision_model is None:
                raise NotConfigured(
                    "this prompt has images and no local vision model is set; "
                    "set HEIMDALL_AI__OLLAMA_VISION_MODEL (10-runbook)"
                )
            model = self.vision_model
            labels: list[str] = []
            images: list[str] = []
            for n, image in enumerate(prompt.images, 1):
                assert_metadata_free(image.data)
                labels.append(f"Image {n}: {image.label}")
                images.append(base64.b64encode(image.data).decode("ascii"))
            user = {"role": "user", "content": "\n".join(labels) + "\n\n" + prompt.user, "images": images}
        messages: list[dict[str, Any]] = [user]
        if prompt.system:
            messages.insert(0, {"role": "system", "content": prompt.system})
        payload: dict[str, Any] = {
            "model": model,
            "messages": messages,
            "stream": False,
            "options": {"num_predict": max_tokens or self._max_tokens, "num_ctx": self._num_ctx},
        }
        if fmt is not None:
            payload["format"] = fmt
        body = await self._post("/api/chat", payload, model)
        if body.get("done_reason") == "length":
            raise ParseError("the output hit max_tokens before it was complete")
        if not isinstance(body.get("message"), dict) or not isinstance(body["message"].get("content"), str):
            raise ParseError("Ollama returned no message")
        return body

    async def _post(self, path: str, payload: dict[str, Any], model: str) -> dict[str, Any]:
        try:
            resp = await self._client.post(self._url + path, json=payload)
        except httpx.TimeoutException as exc:
            raise Timeout("Ollama timed out") from exc
        except httpx.HTTPError as exc:
            raise SourceUnavailable("Ollama unreachable") from exc
        if resp.status_code == 404:
            raise NotConfigured(f"Ollama has no model {model!r}; pull it first (10-runbook)")
        if resp.status_code >= 400:
            raise SourceUnavailable(f"Ollama error {resp.status_code}")
        try:
            body = resp.json()
        except json.JSONDecodeError as exc:
            raise ParseError("Ollama returned invalid JSON") from exc
        if not isinstance(body, dict):
            raise ParseError("Ollama returned an unexpected body")
        return body  # pyright: ignore[reportUnknownVariableType]

    def _provenance(self, body: dict[str, Any], prompt: RenderedPrompt) -> Provenance:
        return Provenance(provider=self.name, model=str(body.get("model") or self.model), prompt=prompt.id)


def _usage(body: dict[str, Any]) -> Usage:
    return Usage(input_tokens=body.get("prompt_eval_count"), output_tokens=body.get("eval_count"))
