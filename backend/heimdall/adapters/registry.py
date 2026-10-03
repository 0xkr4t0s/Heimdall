"""Adapter registry (CORE-012): discovers every sub-package of heimdall.adapters that exports ADAPTER.

Config precedence for one adapter: adapter.toml [config] defaults, then
HEIMDALL_ADAPTER__<NAME>__<KEY> environment variables (02 §7).
"""

from __future__ import annotations

import importlib
import os
import pkgutil
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from typing import Any

import heimdall.adapters as adapters_pkg
from heimdall.adapters.base import Adapter
from heimdall.core.canonical import canonical_json, sha256_hex

_SKIP = {"base", "registry"}


@dataclass(frozen=True)
class RegisteredAdapter:
    adapter: Adapter
    config: dict[str, Any]
    config_hash: str
    missing_requirements: tuple[str, ...]

    @property
    def name(self) -> str:
        return self.adapter.meta.name


def adapter_config(name: str, defaults: Mapping[str, Any], environ: Mapping[str, str]) -> dict[str, Any]:
    config = dict(defaults)
    prefix = f"HEIMDALL_ADAPTER__{name.upper()}__"
    for key, value in environ.items():
        if key.startswith(prefix):
            config[key[len(prefix) :].lower()] = value
    return config


def config_hash(config: Mapping[str, Any]) -> str:
    """Hash of the effective config (NFR-012). Secret-looking values are hashed by presence only."""
    safe = {
        k: ("<set>" if any(s in k for s in ("key", "secret", "token", "password")) else v)
        for k, v in config.items()
    }
    return sha256_hex(canonical_json(safe))


class Registry:
    def __init__(self, adapters: list[Adapter], environ: Mapping[str, str] | None = None) -> None:
        env = os.environ if environ is None else environ
        self._items: dict[str, RegisteredAdapter] = {}
        for adapter in adapters:
            meta = adapter.meta
            if meta.name in self._items:
                raise ValueError(f"duplicate adapter name {meta.name}")
            cfg = adapter_config(meta.name, meta.config, env)
            missing = tuple(r for r in meta.requires if not env.get(r))
            self._items[meta.name] = RegisteredAdapter(adapter, cfg, config_hash(cfg), missing)

    @classmethod
    def discover(cls, environ: Mapping[str, str] | None = None) -> Registry:
        found: list[Adapter] = []
        for module in pkgutil.iter_modules(adapters_pkg.__path__):
            if not module.ispkg or module.name in _SKIP:
                continue
            mod = importlib.import_module(f"{adapters_pkg.__name__}.{module.name}")
            adapter = getattr(mod, "ADAPTER", None)
            if not isinstance(adapter, Adapter):
                raise TypeError(f"heimdall.adapters.{module.name} must export ADAPTER (an Adapter instance)")
            found.append(adapter)
        return cls(found, environ)

    def get(self, name: str) -> RegisteredAdapter | None:
        return self._items.get(name)

    def __iter__(self) -> Iterator[RegisteredAdapter]:
        return iter(sorted(self._items.values(), key=lambda r: r.name))

    def __len__(self) -> int:
        return len(self._items)
