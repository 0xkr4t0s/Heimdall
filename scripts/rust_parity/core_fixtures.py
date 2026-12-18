"""Parity fixtures for the `heimdall-core` crate (ADR-0043), written by the Python reference code.

The Rust tests in `crates/heimdall-core/tests/parity.rs` read what this writes and must agree with
it. Run it from the repository root whenever the Python reference or the case list changes:

    PYTHONPATH=backend uv run --project backend python scripts/rust_parity/core_fixtures.py

(`--no-project --with pydantic==… --with pydantic-settings==… --with structlog --with cryptography
--with "sqlalchemy[asyncio]"`, at the versions in `backend/uv.lock`, works without the system libraries the whole
backend needs.)

Every value here is made up for the test; the vault key is derived from a phrase, and the nonces
are fixed so that a rerun writes the same files.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from pydantic import SecretStr, ValidationError
from pydantic_settings import SettingsError

from heimdall.core import vault
from heimdall.core.canonical import canonical_json, sha256_hex
from heimdall.core.config import Settings
from heimdall.core.logging import redact

OUT = Path(__file__).resolve().parents[2] / "crates" / "heimdall-core" / "tests" / "fixtures"
REDACTED = "[redacted]"
SECRETS = ("db.url", "db.migration_url", "redis_url", "secrets_key", "ai.anthropic_api_key")


def dump(settings: Settings) -> dict[str, Any]:
    """The settings as JSON, with every set secret shown as the Rust side prints it."""

    def scrub(value: Any) -> Any:
        if isinstance(value, dict):
            return {k: scrub(v) for k, v in value.items()}
        if isinstance(value, list):
            return [scrub(v) for v in value]
        return REDACTED if value == "**********" else value

    return scrub(json.loads(settings.model_dump_json()))


def secrets(settings: Settings) -> dict[str, str | None]:
    out: dict[str, str | None] = {}
    for path in SECRETS:
        value: Any = settings
        for part in path.split("."):
            value = getattr(value, part)
        out[path] = value.get_secret_value() if isinstance(value, SecretStr) else None
    return out


def load(env: dict[str, str]) -> dict[str, Any]:
    for key in [k for k in os.environ if k.upper().startswith("HEIMDALL_")]:
        del os.environ[key]
    os.environ.update(env)
    try:
        settings = Settings()
    except (ValidationError, SettingsError):
        return {"error": True}
    finally:
        for key in env:
            os.environ.pop(key, None)
    return {"settings": dump(settings), "secrets": secrets(settings), "map_dir": str(settings.map_dir)}


ENV_CASES: dict[str, dict[str, str]] = {
    "scalars": {
        "HEIMDALL_ENV": "prod",
        "HEIMDALL_LOG_LEVEL": "debug",
        "HEIMDALL_LOG_JSON": "false",
        "HEIMDALL_DB__URL": "postgresql+asyncpg://app:made-up@db:5432/heimdall",
        "HEIMDALL_DB__MIGRATION_URL": "postgresql+asyncpg://owner:made-up@db:5432/heimdall",
        "HEIMDALL_DB__POOL_SIZE": "20",
        "HEIMDALL_REDIS_URL": "redis://redis:6379/1",
        "HEIMDALL_AUTH__COOKIE_SECURE": "true",
        "HEIMDALL_AUTH__SESSION_IDLE_HOURS": "4",
        "HEIMDALL_AI__EFFORT": "medium",
        "HEIMDALL_AI__TIMEOUT_S": "120",
        "HEIMDALL_AI__CAP_DAY_USD": "12.5",
        "HEIMDALL_AI__CAP_CASE_TOKENS": "2000000",
        "HEIMDALL_AI__ANTHROPIC_API_KEY": "made-up-value",
        "HEIMDALL_AI__OLLAMA_URL": "http://ollama:11434",
        "HEIMDALL_BROWSER__HEADLESS": "1",
        "HEIMDALL_BROWSER__LEASE_WAIT_S": "2.5",
        "HEIMDALL_BROWSER__LIVE_VIEW_HOST": "worker-browser",
        "HEIMDALL_EVIDENCE_DIR": "/data/evidence",
        "HEIMDALL_WEB_DIST": "/app/web",
        "HEIMDALL_UPLOAD_MAX_BYTES_OTHER": "5000",
        "HEIMDALL_GEOINT__EXTRA_SKILLS_DIR": "/skills",
        "HEIMDALL_GEOINT__MAX_ROUNDS": "3",
        "HEIMDALL_FUSION__ENGINE_WEIGHT": "3",
    },
    "json_values": {
        "HEIMDALL_AI__PRICES": '{"claude-opus-5-5": {"input": 5, "output": 25}}',
        "HEIMDALL_GEOINT__AUTO_TOOLS": '["media_crop", "geo_*"]',
        "HEIMDALL_EGRESS__ROUTES": (
            '{"direct":{}, "vpn":{"proxy":"http://gluetun:8888","locale":"de-DE",'
            '"timezone":"Europe/Berlin"}, "tor":{"proxy":"socks5h://tor:9050"}}'
        ),
        "HEIMDALL_MAP__IMAGERY": (
            '{"aerial": {"url": "https://tiles.example.org/{z}/{y}/{x}.jpg", "max_zoom": 18, "rate": 1},'
            ' "heights": {"url": "https://dem.example.org/{z}/{x}/{y}.png", "encoding": "terrarium"}}'
        ),
        "HEIMDALL_MAP__FONTSTACKS": '["Noto Sans Regular"]',
        "HEIMDALL_MAP__DIR": "/data/map",
    },
    "whole_section_as_json_then_one_field": {
        "HEIMDALL_AI": '{"model": "some-model", "max_tokens": 100, "refusal_fallback": false}',
        "HEIMDALL_AI__EFFORT": "low",
        "HEIMDALL_DB": '{"pool_size": 3}',
    },
    "section_as_json_and_a_field_for_the_same_key": {
        "HEIMDALL_AI": '{"effort": "low", "model": "some-model"}',
        "HEIMDALL_AI__EFFORT": "max",
    },
    "fields_inside_a_map": {
        "HEIMDALL_AI__PRICES__SOME-MODEL__INPUT": "3",
        "HEIMDALL_AI__PRICES__SOME-MODEL__OUTPUT": "15",
        "HEIMDALL_MAP__IMAGERY__AERIAL__URL": "https://tiles.example.org/{z}/{y}/{x}.jpg",
        "HEIMDALL_MAP__IMAGERY__AERIAL__MAX_ZOOM": "18",
    },
    "json_map_then_a_field_inside_it": {
        "HEIMDALL_AI__PRICES": '{"a": {"input": 1, "output": 2}}',
        "HEIMDALL_AI__PRICES__B__INPUT": "3",
        "HEIMDALL_AI__PRICES__B__OUTPUT": "4",
    },
    "names_in_any_case": {
        "heimdall_env": "lower",
        "Heimdall_Db__Pool_Size": "3",
        "HEIMDALL_ai__EFFORT": "max",
    },
    "unknown_and_adapter_variables_are_ignored": {
        "HEIMDALL_ADAPTER__GEO_OVERPASS__URL": "https://overpass.example.org/api/interpreter",
        "HEIMDALL_NOPE": "1",
        "HEIMDALL_AI__NOPE": "1",
        "HEIMDALL_ENV": "x",
        "OTHER_ENV": "y",
    },
    "egress_route_fields_one_by_one": {
        "HEIMDALL_EGRESS__ROUTES__VPN__PROXY": "http://gluetun:8888",
    },
    "bool_spellings": {
        "HEIMDALL_LOG_JSON": "no",
        "HEIMDALL_AUTH__COOKIE_SECURE": "YES",
        "HEIMDALL_BROWSER__HEADLESS": "on",
        "HEIMDALL_BROWSER__SANDBOX": "f",
        "HEIMDALL_AI__REFUSAL_FALLBACK": "0",
    },
    "bool_spellings_2": {
        "HEIMDALL_LOG_JSON": "Off",
        "HEIMDALL_AUTH__COOKIE_SECURE": "T",
        "HEIMDALL_BROWSER__HEADLESS": "y",
        "HEIMDALL_BROWSER__SANDBOX": "N",
        "HEIMDALL_AI__REFUSAL_FALLBACK": "True",
    },
    "empty_values": {
        "HEIMDALL_AI__OLLAMA_URL": "",
        "HEIMDALL_SECRETS_KEY": "",
        "HEIMDALL_ENV": "",
    },
    "number_spellings": {
        "HEIMDALL_DB__POOL_SIZE": " 7 ",
        "HEIMDALL_AUTH__LOGIN_WINDOW_S": "60.0",
        "HEIMDALL_AI__TIMEOUT_S": "5",
        "HEIMDALL_AI__CAP_DAY_USD": "1e2",
        "HEIMDALL_AI__MAX_TOKENS": "+8000",
        "HEIMDALL_UPLOAD_MAX_BYTES_VIDEO": "1_000",
    },
    "numbers_inside_json": {
        "HEIMDALL_MAP__IMAGERY": (
            '{"a": {"url": "u", "max_zoom": 18.0, "rate": "3", "burst": "8", "refresh_days": 7}}'
        ),
        "HEIMDALL_AI": '{"max_tokens": "100", "refusal_fallback": "no", "cap_case_usd": null}',
    },
    "a_field_under_a_plain_value_is_ignored": {"HEIMDALL_ENV": "prod", "HEIMDALL_ENV__X": "1"},
    "error_bad_json_section_with_a_field": {"HEIMDALL_AI": "not json", "HEIMDALL_AI__EFFORT": "low"},
    "error_list_for_a_section_with_a_field": {"HEIMDALL_AI": "[1]", "HEIMDALL_AI__EFFORT": "low"},
    "error_bad_json_map_with_a_field_inside_it": {
        "HEIMDALL_AI__PRICES": "not json",
        "HEIMDALL_AI__PRICES__B__INPUT": "3",
        "HEIMDALL_AI__PRICES__B__OUTPUT": "4",
    },
    "error_bad_int": {"HEIMDALL_DB__POOL_SIZE": "ten"},
    "error_fraction_for_int": {"HEIMDALL_DB__POOL_SIZE": "7.5"},
    "error_bad_bool": {"HEIMDALL_LOG_JSON": "maybe"},
    "error_bad_choice": {"HEIMDALL_AI__EFFORT": "extreme"},
    "error_choice_case": {"HEIMDALL_AI__EFFORT": "High"},
    "error_negative_cap": {"HEIMDALL_AI__CAP_DAY_TOKENS": "-1"},
    "error_negative_price": {"HEIMDALL_AI__PRICES": '{"m": {"input": -1, "output": 1}}'},
    "error_price_without_output": {"HEIMDALL_AI__PRICES": '{"m": {"input": 1}}'},
    "error_zoom_out_of_range": {"HEIMDALL_MAP__WORLD_ZOOM": "11"},
    "error_imagery_zoom_out_of_range": {"HEIMDALL_MAP__IMAGERY": '{"a": {"url": "u", "max_zoom": 25}}'},
    "error_bad_json_for_a_map": {"HEIMDALL_AI__PRICES": "not json"},
    "error_bad_json_for_a_list": {"HEIMDALL_GEOINT__AUTO_TOOLS": "media_crop,geo_*"},
    "error_imagery_without_url": {"HEIMDALL_MAP__IMAGERY": '{"a": {"title": "A"}}'},
    "error_empty_for_int": {"HEIMDALL_DB__POOL_SIZE": ""},
    "error_bad_encoding": {"HEIMDALL_MAP__IMAGERY": '{"a": {"url": "u", "encoding": "png"}}'},
}

CANONICAL_CASES: list[Any] = [
    None,
    True,
    False,
    0,
    -1,
    2**53 + 1,
    -(2**63),
    2**64 - 1,
    "",
    "plain",
    'quote " backslash \\ slash /',
    "tab\tnewline\ncr\rbell\x07 nul\x00 esc\x1b del\x7f",
    "backspace\b formfeed\f",
    "café ñ 日本語 🛰️ \u2028 \u2029",
    [],
    {},
    [1, "a", None, [2, [3]]],
    {"b": 1, "a": 2, "B": 3, "aa": 4, "": 5, "é": 6, "z": 7, "🛰": 8, "\uffff": 9},
    {"nested": {"y": [{"b": 1, "a": 2}], "x": {"d": None, "c": True}}},
    {"adapter": "geo_overpass", "version": "1.0.0", "at": "2026-10-03T12:00:00+00:00", "n": 3},
    [1.0, 0.1, 0.5, 2.5, 100.0, -0.0, 0.0, -1.5, 1 / 3, 123456789.123, 3.14159],
    [1e15, 1e16, 1e17, 1e22, 1.5e300, 1.7976931348623157e308, 123456789012345680.0, 9007199254740993.0],
    [0.001, 0.0001, 0.00001, 1e-5, 1.5e-7, 5e-324, 2.2250738585072014e-308, 0.000123456],
    [-1e16, -1e-5, -123.456, 1e16 + 2, 999999999999999.9, 9999999999999998.0, 0.30000000000000004],
    {"lat": 48.858370, "lon": 2.294481, "radius_m": 250.0, "confidence": 0.75},
    # Exactly halfway between two shortest candidates: repr() keeps the one with an even last digit.
    [1059438285926254.25, 1059438285926254.75, 26363981746409.3125, -108868734838530.125, 3874628412432.15625],
]

ISO_CASES: list[datetime] = [
    datetime(2026, 10, 3, 12, 0, 0, tzinfo=UTC),
    datetime(2026, 10, 3, 12, 0, 0, 123, tzinfo=UTC),
    datetime(2026, 1, 2, 3, 4, 5, 500000, tzinfo=timezone(timedelta(hours=5, minutes=30))),
    datetime(2026, 1, 2, 3, 4, 5, tzinfo=timezone(timedelta(hours=-8))),
    datetime(1999, 12, 31, 23, 59, 59, 999999, tzinfo=UTC),
    datetime(987, 6, 5, 4, 3, 2, tzinfo=UTC),
]

REDACT_KEYS = [
    "password", "db_pass", "passphrase", "secret", "client_secret", "token", "access_token", "api_key",
    "apikey", "api-key", "API_KEY", "Authorization", "cookie", "set-cookie", "totp", "session_id",
    "url", "name", "key", "user", "compass", "tok", "keys", "author", "case_id", "query", "sessions",
]  # fmt: skip

REDACT_VALUES: list[Any] = [
    {"user": "ana", "password": "x", "nested": {"api_key": "y", "ok": 1, "list": [{"token": "z"}, 2]}},
    [{"cookie": "c"}, "plain", 3],
    "just a string",
    {"headers": {"Authorization": "Bearer x", "Accept": "*/*"}, "session": {"id": 1}},
]

def vault_fixture() -> dict[str, Any]:
    phrase = "heimdall parity fixture"
    master = base64.urlsafe_b64encode(hashlib.sha256(phrase.encode()).digest()).decode()
    other = base64.urlsafe_b64encode(hashlib.sha256(b"another key").digest()).decode()
    counter = iter(range(1, 1000))
    vault.os.urandom = lambda n: bytes([next(counter)] * n)  # fixed nonces: reruns write the same file
    box = vault.Vault(SecretStr(master))
    values = ["made-up-value-0001", "", "short", "ünïcode ✓ value", "x" * 300]
    return {
        "phrase": phrase,
        "id": box.key_id,
        "other_phrase": "another key",
        "other_id": vault.Vault(SecretStr(other)).key_id,
        "sealed": [
            {"name": name, "value": value, "sealed": box.seal(name, value), "hint": vault.hint(value)}
            for name in (vault.ANTHROPIC_API_KEY, "mapillary_token")
            for value in values
        ],
        "setting_names": {name: vault.setting_key(name) for name in (vault.ANTHROPIC_API_KEY,)},
        "hints": {v: vault.hint(v) for v in ["", "12345678", "123456789", "abcdefghijkl", "日本語日本語日本語"]},
    }


def write(name: str, value: Any) -> None:
    text = json.dumps(value, indent=1, ensure_ascii=False, sort_keys=True) + "\n"
    (OUT / name).write_text(text, encoding="utf-8")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    write(
        "settings.json",
        {
            "defaults": load({}),
            "cases": [{"name": name, "env": env, **load(env)} for name, env in ENV_CASES.items()],
        },
    )
    write(
        "canonical.json",
        {
            "values": [
                {"value": v, "canonical": canonical_json(v), "sha256": sha256_hex(canonical_json(v))}
                for v in CANONICAL_CASES
            ],
            "isoformat": [
                {
                    "unix_micros": round((at - datetime(1970, 1, 1, tzinfo=UTC)) / timedelta(microseconds=1)),
                    "offset_s": round(at.utcoffset().total_seconds()),  # type: ignore[union-attr]
                    "text": at.isoformat(),
                }
                for at in ISO_CASES
            ],
        },
    )
    write(
        "redact.json",
        {
            "keys": {key: redact("v", key) == REDACTED for key in REDACT_KEYS},
            "values": [{"value": v, "redacted": redact(v)} for v in REDACT_VALUES],
        },
    )
    write("vault.json", vault_fixture())


if __name__ == "__main__":
    main()
