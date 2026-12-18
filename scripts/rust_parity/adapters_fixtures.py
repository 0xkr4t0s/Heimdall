"""Parity fixtures for the `heimdall-adapters` crate (card R27, ADR-0043), written by the Python
reference's `Registry.discover()` (`heimdall/adapters/registry.py`).

The catalogue is the Rust stand-in for `discover()`: the list of compiled-in adapters. This writes
what `discover()` finds and what the registry makes of each adapter under two environments, so the
Rust test `crates/heimdall-adapters/tests/parity.rs` can check that every adapter in the catalogue
is one the reference has, under the same name, and that the registry treats it as Python does.
Adapters still to port are in the fixture and not in the catalogue; each adapter card adds its line
and the test picks it up.

Run it from the repository root, on Python 3.12 as the backend image runs:

    PYTHONPATH=backend uv run --no-project --python 3.12 --with pydantic==2.13.5 \
        --with pydantic-settings==2.15.0 --with structlog==26.1.0 --with httpx==0.28.1 \
        --with httpx2==2.13.1 --with playwright==1.63.0 --with selectolax==1.0.0 \
        --with pyyaml==6.0.3 --with cryptography --with redis --with pillow --with numpy \
        --with warcio --with phonenumbers --with publicsuffixlist --with dnspython \
        python scripts/rust_parity/adapters_fixtures.py

Importing every adapter pulls their own imports; add a `--with` for any that is missing. `--check`
compares with the committed file instead of writing it. The environments are made up, and a rerun
writes the same file.

What it writes, `crates/heimdall-adapters/tests/fixtures/catalogue.json`:
- `adapters`: every adapter `discover()` returns, in its order (by name), with `name`, `version`,
  `kind`, the package it was found in, its `requires` and the text of its `adapter.toml` (so the
  registry can be checked on every reference adapter before any is ported).
- `environments`: two made-up environments (empty; every `[config]` key and an `api_key`
  overridden, every required variable set), each with, per adapter, the effective `config`,
  `config_hash` and `missing_requirements`. No reference adapter has `requires` today; the
  registry's handling of it is proven in `heimdall-adapter-sdk`.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from heimdall.adapters.registry import Registry

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-adapters" / "tests" / "fixtures" / "catalogue.json"


def overrides(registry: Registry) -> dict[str, str]:
    """Every `[config]` key of every adapter overridden, an `api_key` added, every requirement set."""
    env: dict[str, str] = {}
    for reg in registry:
        prefix = f"HEIMDALL_ADAPTER__{reg.name.upper()}__"
        for key in sorted(reg.adapter.meta.config):
            env[prefix + key.upper()] = f"{reg.name}-{key}-override"
        env[prefix + "API_KEY"] = f"{reg.name}-made-up-key"
        for variable in reg.adapter.meta.requires:
            env[variable] = "made-up-value"
    # A variable of another adapter's prefix and an unrelated one change nothing.
    env["HEIMDALL_ADAPTER__NOT_AN_ADAPTER__X"] = "ignored"
    env["HEIMDALL_LOG_LEVEL"] = "debug"
    return env


def manifest(name: str) -> str:
    return (ROOT / "backend" / "heimdall" / "adapters" / name / "adapter.toml").read_text()


def describe(registry: Registry) -> dict[str, Any]:
    return {
        reg.name: {
            "config": reg.config,
            "config_hash": reg.config_hash,
            "missing_requirements": list(reg.missing_requirements),
        }
        for reg in registry
    }


def build() -> dict[str, Any]:
    plain = Registry.discover({})
    full_env = overrides(plain)
    environments = []
    for label, env in (("empty", {}), ("overridden", full_env)):
        environments.append({"label": label, "environ": env, "adapters": describe(Registry.discover(env))})
    return {
        "adapters": [
            {
                "name": reg.name,
                "version": reg.adapter.meta.version,
                "kind": reg.adapter.meta.kind,
                "package": type(reg.adapter).__module__.rsplit(".", 1)[0],
                "requires": list(reg.adapter.meta.requires),
                "manifest": manifest(reg.name),
            }
            for reg in plain
        ],
        "environments": environments,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="fail if the committed file differs")
    args = parser.parse_args()
    text = json.dumps(build(), indent=2, sort_keys=True, ensure_ascii=False) + "\n"
    if args.check:
        if not OUT.exists() or OUT.read_text() != text:
            sys.stderr.write(f"{OUT.relative_to(ROOT)} is out of date: rerun this script\n")
            return 1
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(text)
    sys.stdout.write(f"wrote {OUT.relative_to(ROOT)}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
