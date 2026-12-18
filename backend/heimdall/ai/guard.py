"""Secrets never reach a model (06 §7, NFR-008).

Prompts are built only from evidence text, entities and notes, but a pasted note could still hold a
key. Before anything is sent, `check_prompt` refuses a prompt that contains any configured secret.
"""

from __future__ import annotations

import os
import re
from collections.abc import Iterable, Mapping
from urllib.parse import urlsplit

from pydantic import BaseModel, SecretStr

from heimdall.ai.prompts import RenderedPrompt
from heimdall.core.config import Settings
from heimdall.core.errors import InvalidInput

_SECRET_ENV = re.compile(r"pass(word)?|secret|token|api[_-]?key|private[_-]?key", re.I)
_MIN_LEN = 8  # shorter values ("false", ports) would match ordinary text


def _secret_strs(model: BaseModel) -> Iterable[str]:
    for name in type(model).model_fields:
        value = getattr(model, name)
        if isinstance(value, SecretStr):
            yield value.get_secret_value()
        elif isinstance(value, BaseModel):
            yield from _secret_strs(value)


def secret_values(settings: Settings, environ: Mapping[str, str] | None = None) -> frozenset[str]:
    """Every secret this process knows: SecretStr settings, proxy passwords, and secret-named env vars."""
    env = os.environ if environ is None else environ
    found = set(_secret_strs(settings))
    for route in settings.egress_routes.values():
        if route.proxy and (password := urlsplit(route.proxy).password):
            found.add(password)
    for key, value in env.items():
        if key.startswith(("HEIMDALL_", "ANTHROPIC_")) and _SECRET_ENV.search(key):
            found.add(value)
    for value in list(found):
        # database and redis URLs: their passwords on their own too
        if "://" in value and (password := urlsplit(value).password):
            found.add(password)
    return frozenset(v for v in found if len(v) >= _MIN_LEN)


def check_prompt(prompt: RenderedPrompt, secrets: frozenset[str]) -> None:
    text = "\n".join([prompt.system, prompt.user, *(image.label for image in prompt.images)])
    if any(secret in text for secret in secrets):
        # Never say which secret, not even in the error.
        raise InvalidInput(f"{prompt.id}: the prompt contains a configured secret; it was not sent")
