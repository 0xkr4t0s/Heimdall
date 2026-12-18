"""Parity fixtures for the `heimdall-ai` crate (card R10, ADR-0043), written by the Python reference.

The Rust tests in `crates/heimdall-ai/tests/parity.rs` read what this writes and must agree with it.
Run it from the repository root whenever the Python reference or the case list changes:

    cd backend && uv run python ../scripts/rust_parity/ai_fixtures.py

`--check` rewrites nothing and fails when a fixture would change. `--fuzz N --seed S --out DIR` writes
N extra random cases per family into DIR instead (for a review; point `AI_PARITY_DIR` at it).

What it covers, all without a network or a database:
- prompts: loading prompt files (markers, versions, newlines, Python's whitespace) and rendering;
- the secret guard: which values count as secrets for a set of environment variables, and which
  prompts it refuses;
- the spend ledger's rules: prices by model prefix, micro-dollars, the prompt estimate, the refusal
  messages, the limits and key bodies the routes accept or refuse with pydantic's errors;
- the Claude provider: the requests the Anthropic SDK sends (retries included) and what each answer
  becomes, against a mock transport; the SDK's schema transform for structured output;
- the Ollama provider: the requests it sends and what each answer becomes.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import io
import json
import os
import random
import sys
import tempfile
from collections.abc import Callable
from pathlib import Path
from types import SimpleNamespace
from typing import Any, Literal

import httpx
import httpx2
from anthropic import AsyncAnthropic
from anthropic.lib._parse._transform import transform_schema
from PIL import Image
from pydantic import BaseModel, Field, ValidationError

from heimdall.ai import ledger, prompts
from heimdall.ai.guard import check_prompt, secret_values
from heimdall.ai.images import prepare_image
from heimdall.ai.prompts import PromptError, RenderedPrompt
from heimdall.ai.providers.claude import ClaudeProvider
from heimdall.ai.providers.ollama import OllamaProvider
from heimdall.api.routes.ai import AnthropicKeyIn
from heimdall.core.config import Settings
from heimdall.core.egress import ResolvedRoute
from heimdall.core.errors import AdapterError

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates" / "heimdall-ai" / "tests" / "fixtures"


def write(out: Path, name: str, data: Any, check: bool) -> bool:
    text = json.dumps(data, indent=1, ensure_ascii=False, sort_keys=False) + "\n"
    path = out / name
    if check:
        same = path.exists() and path.read_text(encoding="utf-8") == text
        if not same:
            print(f"DIFF {path}", file=sys.stderr)  # noqa: T201
        return same
    out.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return True


def error_of(exc: BaseException) -> dict[str, Any]:
    if isinstance(exc, AdapterError):
        out: dict[str, Any] = {"class": exc.error_class, "message": str(exc)}
        retry_after = getattr(exc, "retry_after", None)
        if retry_after is not None:
            out["retry_after"] = retry_after
        usage = getattr(exc, "usage", None)
        if usage is not None:
            out["usage"] = [usage.input_tokens, usage.output_tokens]
        return out
    return {"class": "exception", "type": type(exc).__name__}


# Python's str.isspace() characters, for fuzzing the prompt reader.
PY_SPACES = "\t\n\x0b\x0c\r\x1c\x1d\x1e\x1f \x85\xa0\u1680\u2000\u2005\u200a\u2028\u2029\u202f\u205f\u3000"


# --- prompts -------------------------------------------------------------------------------------


def prompt_result(fn: Callable[[], Any]) -> dict[str, Any]:
    try:
        return {"ok": fn()}
    except PromptError as exc:
        return {"error": str(exc)}
    except UnicodeDecodeError:
        return {"error_kind": "decode"}


def loaded(p: prompts.Prompt) -> dict[str, Any]:
    return {
        "id": p.id,
        "name": p.name,
        "version": p.version,
        "system": p.system,
        "user": p.user,
        "variables": sorted(p.variables),
    }


HAND_PROMPT_DIRS: list[dict[str, Any]] = [
    {
        "files": {
            "greet.v1.md": "=== user ===\nHello {{who}}",
            "greet.v2.md": "notes\n=== system ===\nYou greet.\n=== user ===\nHi {{ who }}, about {{topic}}",
            "greeting.v9.md": "=== user ===\nother prompt",
            "greet.v10.md.bak": "=== user ===\nnot a prompt file",
            "greet.v0.md": "=== user ===\nversion zero is not a version",
            "greet.v03.md": "=== user ===\nleading zero",
            "Greet.v4.md": "=== user ===\nupper case is another name",
        },
        "ops": [
            {"op": "versions", "name": "greet"},
            {"op": "versions", "name": "greeting"},
            {"op": "versions", "name": "Greet"},
            {"op": "versions", "name": "nothing"},
            {"op": "load", "name": "greet"},
            {"op": "load", "name": "greet", "version": 1},
            {"op": "load", "name": "greet", "version": 3},
            {"op": "load", "name": "missing"},
            {"op": "render", "name": "greet", "values": {"who": "{{topic}}", "topic": "cats"}},
            {"op": "render", "name": "greet", "values": {"who": "x"}},
            {
                "op": "render",
                "name": "greet",
                "values": {"who": "x", "topic": "y", "zeta": "1", "alpha": "2"},
            },
            {"op": "render", "name": "greet", "values": {"alpha": "2"}},
            {"op": "render", "name": "greet", "version": 1, "values": {"who": "\\1 \\g<0> $1"}},
        ],
    },
    {
        "files": {
            "a.v1.md": "=== user ===\n{{x}}",
            "nouser.v1.md": "=== system ===\nonly a system part",
            "emptyuser.v1.md": "=== system ===\nsys\n=== user ===\n   \n\t",
            "twice.v1.md": "=== user ===\none\n=== user ===\ntwo",
            "twosys.v1.md": "=== system ===\na\n=== system ===\nb\n=== user ===\nc",
            "nomarker.v1.md": "just text {{x}}",
            "crlf.v1.md": "pre\r\n=== system ===\r\nS {{a}}\r\n=== user ===\r\nU {{b}}\r\n",
            "cr.v1.md": "=== system ===\rS\r=== user ===\rU {{ b }}\r",
            "trail.v1.md": "=== system === \t\nS\n=== user ===   \nU",
            "badmarker.v1.md": "=== System ===\nS\n==== user ===\nU\n === user ===\nV\n=== user ===\nW",
            "midline.v1.md": "text === user === text\n=== user ===\nreal",
            "userfirst.v1.md": "=== user ===\nU\n=== system ===\nS",
            "spaces.v1.md": (
                "=== user ===\x1c\x1d\n"
                "\x1fhello {{\u3000name\u2003}} {{ name}} {{Name}} {{ 9x }} {{_ok}}\x85\xa0"
            ),
            "ws.v1.md": "=== user ===\n{{\ta\n}} {{\x0bb\x0c}} {{ c d }} {{}}",
            "unicode.v1.md": "=== system ===\nÄ ünïcödé {{välue}} {{value}}\n=== user ===\n日本 {{value}} 🙂",
            "bad.v1.md": None,  # invalid UTF-8, written as bytes below
        },
        "ops": [
            {"op": "load", "name": "a"},
            {"op": "load", "name": "nouser"},
            {"op": "load", "name": "emptyuser"},
            {"op": "load", "name": "twice"},
            {"op": "load", "name": "twosys"},
            {"op": "load", "name": "nomarker"},
            {"op": "load", "name": "crlf"},
            {"op": "render", "name": "crlf", "values": {"a": "1", "b": "2"}},
            {"op": "load", "name": "cr"},
            {"op": "load", "name": "trail"},
            {"op": "load", "name": "badmarker"},
            {"op": "load", "name": "midline"},
            {"op": "load", "name": "userfirst"},
            {"op": "load", "name": "spaces"},
            {"op": "render", "name": "spaces", "values": {"name": "N", "_ok": "K"}},
            {"op": "load", "name": "ws"},
            {"op": "render", "name": "ws", "values": {"a": "A", "b": "B"}},
            {"op": "load", "name": "unicode"},
            {"op": "render", "name": "unicode", "values": {"value": "v"}},
            {"op": "render", "name": "a"},
            {"op": "render", "name": "a", "values": {"x": "1", "y": "2"}},
            {"op": "load", "name": "bad"},
        ],
    },
]

FUZZ_PIECES = [
    "=== user ===",
    "=== system ===",
    "=== user === ",
    "===  user ===",
    "=== user ===\t",
    "{{x}}",
    "{{ y }}",
    "{{z9}}",
    "{{X}}",
    "{{ x}}",
    "{{x }}",
    "{{_}}",
    "{{9}}",
    "{ {x}}",
    "{{{x}}}",
    "text",
    "ü",
    "",
]


def fuzz_prompt_dirs(rng: random.Random, count: int) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for n in range(count):
        files: dict[str, Any] = {}
        ops: list[dict[str, Any]] = []
        for v in range(1, rng.randint(1, 3) + 1):
            lines = []
            for _ in range(rng.randint(0, 8)):
                piece = rng.choice(FUZZ_PIECES)
                if rng.random() < 0.3:
                    piece = rng.choice(PY_SPACES) + piece + rng.choice(PY_SPACES)
                lines.append(piece)
            sep = rng.choice(["\n", "\r\n", "\r", "\n\n"])
            files[f"f{n}.v{v}.md"] = sep.join(lines)
            ops.append({"op": "load", "name": f"f{n}", "version": v})
            values = {
                k: rng.choice(["1", "{{x}}", "", "é"]) for k in rng.sample(["x", "y", "z9", "X", "_"], 2)
            }
            ops.append({"op": "render", "name": f"f{n}", "version": v, "values": values})
        ops.append({"op": "versions", "name": f"f{n}"})
        out.append({"files": files, "ops": ops})
    return out


def run_prompt_dir(case: dict[str, Any]) -> dict[str, Any]:
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        for name, text in case["files"].items():
            if text is None:
                (directory / name).write_bytes(b"=== user ===\n\xff\xfe bad")
            else:
                # newline="" writes the text exactly as given (\r stays \r).
                with open(directory / name, "w", encoding="utf-8", newline="") as fh:
                    fh.write(text)
        results = []
        for op in case["ops"]:
            name, version = op["name"], op.get("version")
            if op["op"] == "versions":
                results.append({"ok": prompts.versions(name, directory)})
            elif op["op"] == "load":
                results.append(
                    prompt_result(
                        lambda name=name, version=version: loaded(prompts.load(name, version, directory))
                    )
                )
            else:
                values = op.get("values", {})

                def render(
                    name: str = name, version: int | None = version, values: dict[str, str] = values
                ) -> dict[str, str]:
                    r = prompts.render(prompts.load(name, version, directory), **values)
                    return {"id": r.id, "system": r.system, "user": r.user}

                results.append(prompt_result(render))
        return {"files": case["files"], "ops": case["ops"], "results": results}


def prompts_fixture(rng: random.Random, fuzz: int) -> dict[str, Any]:
    shipped = []
    for path in sorted(prompts.PROMPTS_DIR.glob("*.md")):
        name, version = path.name.removesuffix(".md").rsplit(".v", 1)
        p = prompts.load(name, int(version))
        values = {v: f"<{v}>" for v in sorted(p.variables)}
        r = prompts.render(p, **values)
        shipped.append(
            {"file": path.name, "loaded": loaded(p), "rendered": {"system": r.system, "user": r.user}}
        )
    cases = HAND_PROMPT_DIRS if not fuzz else []
    cases = cases + fuzz_prompt_dirs(rng, fuzz or 40)
    return {"shipped": shipped, "dirs": [run_prompt_dir(c) for c in cases]}


# --- secret guard --------------------------------------------------------------------------------

HAND_ENVS: list[dict[str, str]] = [
    {},
    {
        "HEIMDALL_AI__ANTHROPIC_API_KEY": "sk-ant-very-secret",
        "HEIMDALL_EGRESS__ROUTES": json.dumps(
            {"direct": {}, "vpn": {"proxy": "http://user:proxy-pass-123@gluetun:8888"}}
        ),
        "HEIMDALL_ADAPTER__SHODAN__API_KEY": "shodan-key-0000",
        "HEIMDALL_LOG_LEVEL": "DEBUGGING",
        "PATH": "/x",
    },
    {
        "HEIMDALL_DB__URL": "postgresql+asyncpg://app:db-password-1@db:5432/heimdall",
        "HEIMDALL_DB__MIGRATION_URL": "postgresql://owner:owner-pass-99@db/heimdall",
        "HEIMDALL_REDIS_URL": "redis://:redis-pass-77@redis:6379/0",
        "HEIMDALL_SECRETS_KEY": "c2VjcmV0cy1rZXktMzItYnl0ZXMtbG9uZy0xMjM0NTY=",
    },
    {
        "HEIMDALL_X_PASSWORD": "short",
        "HEIMDALL_Y_PASS": "longenough",
        "HEIMDALL_Z_TOKEN": "tok-12345678",
        "heimdall_lower_token": "lowercase-prefix-isnt-read",
        "ANTHROPIC_API_KEY": "sk-ant-ambient-key",
        "ANTHROPIC_BASE_URL": "https://example.invalid",
        "OPENAI_API_KEY": "sk-not-ours-at-all",
        "HEIMDALL_PRIVATE-KEY_X": "private-key-value",
        "HEIMDALL_PRIVATEKEY": "privatekey-value",
        "HEIMDALL_APIKEY": "apikey-value-1",
        "HEIMDALL_API-KEY": "apikey-value-2",
        "HEIMDALL_SeCrEt": "mixed-case-name",
        "HEIMDALL_PASSPORT": "passport-not-a-pass?",
        "HEIMDALL_SECRET_URL": "https://user:url-password-5@host/x",
        "HEIMDALL_TOKEN_URL": "redis://:@host/0",
        "HEIMDALL_TOKEN_EMPTY": "",
    },
    {
        "HEIMDALL_EGRESS__ROUTES": json.dumps(
            {
                "a": {"proxy": "socks5://u:p@h:1080"},
                "b": {"proxy": "http://only-user@h:8888"},
                "c": {"proxy": "http://u:@h:8888"},
                "d": {"proxy": "http://u:pass:with:colons-123@h:8888"},
                "e": {"proxy": "http://a@b:p%40ss-encoded@h:8888"},
            }
        ),
    },
    {"HEIMDALL_SECRET_X": "schemeless://but:has-password@x"},
    {"HEIMDALL_SECRET_X": "  http://u:leading-space-pw@x"},
    {"HEIMDALL_SECRET_X": "http://u:tab\tin-password@x"},
    {"HEIMDALL_SECRET_X": "1http://u:not-a-scheme-1@x"},
    {"HEIMDALL_SECRET_X": "x y://u:space-in-scheme@x"},
    {"HEIMDALL_SECRET_X": "http:/u:single-slash-pw@x"},
    {"HEIMDALL_SECRET_X": "http://u:pw-in-v6-host@[::1]:5"},
    {"HEIMDALL_SECRET_X": "mailto:a://u:inner-password@x"},
    {"HEIMDALL_AI__ANTHROPIC_API_KEY": ""},
]


def guard_case(env: dict[str, str]) -> dict[str, Any]:
    saved = dict(os.environ)
    try:
        os.environ.clear()
        os.environ.update(env)
        try:
            settings = Settings()
        except Exception as exc:
            return {"env": env, "settings_error": type(exc).__name__}
        try:
            found = sorted(secret_values(settings, env))
        except ValueError:
            return {"env": env, "error": "ValueError"}
        return {"env": env, "secrets": found}
    finally:
        os.environ.clear()
        os.environ.update(saved)


def fuzz_envs(rng: random.Random, count: int) -> list[dict[str, str]]:
    names = [
        "HEIMDALL_A_TOKEN",
        "HEIMDALL_PASS",
        "HEIMDALL_X",
        "ANTHROPIC_SECRET",
        "OTHER_TOKEN",
        "HEIMDALL_KEY",
    ]
    values = [
        "http://u:{p}@h",
        "{p}",
        "redis://:{p}@r/0",
        "x://[v1.a]:{p}@h",
        "http://u:{p}@[bad",
        "http://u:{p}@ex\uff0fample",
        "http://u:{p}@ex\u2100ample",
        "\x01http://u:{p}@h",
        "http://u:{p}@h]",
        "a+b.c://u:{p}@h",
    ]
    out = []
    for _ in range(count):
        env = {}
        for name in rng.sample(names, rng.randint(1, 3)):
            pw = "".join(rng.choice("abcXYZ019:@-%") for _ in range(rng.randint(0, 12)))
            env[name] = rng.choice(values).format(p=pw)
        out.append(env)
    return out


CHECKS = [
    ({"system": "", "user": "nothing here"}, []),
    ({"system": "", "user": "note: key is shodan-key-0000"}, ["shodan-key-0000"]),
    ({"system": "s hunter2-secret", "user": "x"}, ["hunter2-secret"]),
    ({"system": "", "user": "x", "labels": ["photo of hunter2-secret"]}, ["hunter2-secret"]),
    ({"system": "hunter2-", "user": "secret"}, ["hunter2-\nsecret"]),
    ({"system": "", "user": "HUNTER2-SECRET"}, ["hunter2-secret"]),
]


def guard_fixture(rng: random.Random, fuzz: int) -> dict[str, Any]:
    envs = (HAND_ENVS if not fuzz else []) + fuzz_envs(rng, fuzz or 40)
    checks = []
    for parts, secrets in CHECKS:
        images = tuple(SimpleNamespace(label=label) for label in parts.get("labels", []))
        prompt = RenderedPrompt(id="t.v1", system=parts["system"], user=parts["user"], images=images)  # type: ignore[arg-type]
        try:
            check_prompt(prompt, frozenset(secrets))
            result: dict[str, Any] = {"ok": True}
        except AdapterError as exc:
            result = error_of(exc)
        checks.append({"prompt": parts, "secrets": secrets, "result": result})
    return {"envs": [guard_case(e) for e in envs], "checks": checks}


# --- ledger rules --------------------------------------------------------------------------------


def limits_body(rng: random.Random) -> str:
    """A request body for PUT /api/ai/spend-limits, as JSON text (keys in the order sent)."""
    fields = ["case_tokens", "day_tokens", "case_usd", "day_usd", "prices", "extra", "Case_tokens"]
    values: list[Any] = [
        None,
        0,
        1,
        -1,
        1500,
        10**13,
        10**13 + 1,
        2**70,
        1.5,
        2.0,
        -0.5,
        10**7,
        10**7 + 0.5,
        1e300,
        "12",
        " 7 ",
        "1_000",
        "1e3",
        "2.5",
        "x",
        "",
        True,
        False,
        [],
        {},
        "inf",
        "nan",
        "-0",
        "0x10",
    ]
    price_values: list[Any] = [
        {"input": 5, "output": 25},
        {"input": 0, "output": 0},
        {"input": 1.25, "output": "3"},
        {"input": -1, "output": 1},
        {"input": 100_001, "output": 1},
        {"input": 1},
        {},
        {"input": 1, "output": 2, "x": 3},
        "5",
        None,
        [1, 2],
        {"input": True, "output": "nan"},
    ]
    body: dict[str, Any] = {}
    for name in rng.sample(fields, rng.randint(0, 5)):
        if name == "prices":
            choice = rng.random()
            if choice < 0.1:
                body[name] = {f"m{i}": {"input": 1, "output": 1} for i in range(rng.choice([50, 51]))}
            elif choice < 0.15:
                body[name] = [1]
            elif choice < 0.2:
                body[name] = None
            else:
                names = ["claude-opus-5-5", "claude", "", "llama", "claude-opus-5-5-2026"]
                body[name] = {n: rng.choice(price_values) for n in rng.sample(names, rng.randint(0, 3))}
        else:
            body[name] = rng.choice(values)
    return json.dumps(body)


HAND_LIMITS = [
    "{}",
    '{"case_tokens": 1500}',
    '{"case_tokens": -1}',
    '{"day_usd": 2.0, "prices": {"claude-test": {"input": 5, "output": 25}}}',
    '{"case_tokens": "abc", "day_tokens": 1.5, "case_usd": -1, "day_usd": "x", "zzz": 1, "aaa": 2}',
    '{"prices": {"b": {"input": -1}, "a": {"output": "x", "input": 1, "extra": 1}}}',
    '{"prices": {"a": {"input": 1, "output": 1}, "a": {"input": 2, "output": 2}}}',
    '{"case_usd": 10000000}',
    '{"case_usd": 10000000.000001}',
    '{"case_tokens": 10000000000000.0}',
    '{"case_tokens": 1e13}',
    '{"case_tokens": 1e14}',
    '{"case_tokens": 123456789012345678901234567890}',
    '{"case_tokens": "  42  "}',
    '{"case_tokens": "4_2"}',
    '{"case_tokens": "42.0"}',
    '{"case_tokens": "42.5"}',
    '{"case_tokens": true}',
    '{"case_usd": true}',
    '{"case_usd": "1e2"}',
    '{"case_usd": " 1.5 "}',
    '{"case_usd": "infinity"}',
    '{"prices": null}',
    '{"prices": []}',
    '{"prices": {"x": null}}',
    '{"prices": {"x": "1"}}',
    "[]",
    '"x"',
    "null",
    '{"case_tokens": null, "day_tokens": null, "case_usd": null, "day_usd": null, "prices": {}}',
]


def limits_case(text: str) -> dict[str, Any]:
    body = json.loads(text)
    try:
        limits = ledger.SpendLimits.model_validate(body, from_attributes=True)
    except ValidationError as exc:
        errors = [{"loc": ["body", *e["loc"]], "msg": e["msg"]} for e in exc.errors()]
        return {"body": text, "errors": errors}
    return {"body": text, "ok": limits.model_dump(mode="json"), "capped": limits.capped}


HAND_KEYS = [
    '{"api_key": "sk-ant-api03-kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkQ7rT"}',
    '{"api_key": "  sk-ant-api03-kkkkkkkkkkkkkkkkkkkkkkQ7rT\\n"}',
    '{"api_key": "too short"}',
    '{"api_key": "sk-ant-api03-zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz tail"}',
    '{"api_key": "12345678901234567890"}',
    '{"api_key": "1234567890123456789"}',
    '{"api_key": "\\u00a0abcdefghijklmnopqrstuvwxyz\\u00a0"}',
    '{"api_key": "abcdefghij\\u200bklmnopqrstuvwxyz"}',
    '{"api_key": "abcdefghij\\u2003klmnopqrstuvwxyz"}',
    '{"api_key": "abcdefghij\\u001cklmnopqrstuvwxyz"}',
    '{"api_key": "\\u001cabcdefghijklmnopqrstuvwxyz"}',
    '{"api_key": 12345678901234567890123}',
    '{"api_key": null}',
    '{"api_key": ["x"]}',
    '{"key": "sk-ant-api03-kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkQ7rT"}',
    '{"api_key": "sk-ant-api03-kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkQ7rT", "extra": 1}',
    "{}",
    "[]",
    '{"api_key": "' + "k" * 500 + '"}',
    '{"api_key": "' + "k" * 501 + '"}',
    '{"api_key": "ünïcödé-ünïcödé-ünïcödé"}',
]


def key_case(text: str) -> dict[str, Any]:
    body = json.loads(text)
    try:
        key = AnthropicKeyIn.model_validate(body, from_attributes=True)
    except ValidationError as exc:
        errors = [{"loc": ["body", *e["loc"]], "msg": e["msg"]} for e in exc.errors()]
        return {"body": text, "errors": errors}
    return {"body": text, "ok": key.api_key.get_secret_value()}


def totals(rng: random.Random) -> ledger.Totals:
    return ledger.Totals(
        hosted_tokens=rng.choice([0, 1, 999, 1000, 1200, 2500, 10**9, 1234567]),
        cost_micros=rng.choice([0, 1, 4999, 5000, 750_000, 2_250_000, 2_000_000, 10**12, 1_005_000, 125_000]),
    )


def limits_of(rng: random.Random) -> ledger.SpendLimits:
    prices = {}
    for name in rng.sample(["claude-opus-5-5", "claude", "claude-test", "", "other"], rng.randint(0, 3)):
        prices[name] = ledger.TokenPrice(
            input=rng.choice([0, 1, 5, 2.5, 0.1, 15, 3.75]), output=rng.choice([0, 1, 25, 7.5, 0.3, 75])
        )
    return ledger.SpendLimits(
        case_tokens=rng.choice([None, 0, 1000, 1500, 2500, 10**6]),
        day_tokens=rng.choice([None, 0, 1000, 2500, 10**7]),
        case_usd=rng.choice([None, 0, 0.75, 2.0, 1.005, 0.125, 1e-7]),
        day_usd=rng.choice([None, 0, 2.0, 10, 0.005, 1234567.891]),
        prices=prices,
    )


def ledger_fixture(rng: random.Random, fuzz: int) -> dict[str, Any]:
    n = fuzz or 300
    price_for = []
    for _ in range(n // 3):
        names = rng.sample(
            ["claude-opus-5-5", "claude", "claude-opus", "", "llama3.1", "c"], rng.randint(0, 4)
        )
        prices = {name: ledger.TokenPrice(input=i, output=i + 1) for i, name in enumerate(names)}
        model = rng.choice(
            ["claude-opus-5-5-20260301", "claude-haiku", "llama3.1:8b", "claude-opus-5-5", "", "c"]
        )
        price = ledger.SpendLimits(prices=prices).price_for(model)
        price_for.append(
            {
                "prices": {k: [v.input, v.output] for k, v in prices.items()},
                "model": model,
                "price": None if price is None else [price.input, price.output],
            }
        )
    micros = []
    for _ in range(n // 3):
        p = ledger.TokenPrice(
            input=rng.choice([0, 1, 5, 2.5, 0.1, 0.3, 3.75, 15.5, 99999.99]),
            output=rng.choice([0, 1, 25, 7.5, 0.7, 1.25]),
        )
        i, o = rng.choice([0, 1, 3, 7, 100, 999_999, 10**6, 10**9]), rng.choice([0, 1, 5, 333, 10**5])
        micros.append({"price": [p.input, p.output], "tokens": [i, o], "micros": p.micros(i, o)})
    for value in [0.5, 1.5, 2.5, 0.125, 2.675, 1e-7, 1234.5]:
        p = ledger.TokenPrice(input=value, output=0)
        micros.append({"price": [value, 0], "tokens": [1, 0], "micros": p.micros(1, 0)})
    estimates = []
    for _ in range(n // 6):
        system = "s" * rng.randint(0, 50)
        user = rng.choice(["u", "ü", "日本", "🙂", "a b"]) * rng.randint(0, 40)
        images = [
            SimpleNamespace(
                width=rng.randint(1, 2000), height=rng.randint(1, 2000), label="l" * rng.randint(0, 9)
            )
            for _ in range(rng.randint(0, 3))
        ]
        prompt = RenderedPrompt(id="p.v1", system=system, user=user, images=tuple(images))  # type: ignore[arg-type]
        estimates.append(
            {
                "system": system,
                "user": user,
                "images": [[i.width, i.height, i.label] for i in images],
                "estimate": list(ledger.estimate_input_tokens(prompt)),
            }
        )
    usd = [
        {"micros": m, "text": ledger._usd(m)}  # pyright: ignore[reportPrivateUsage]
        for m in [
            0,
            1,
            4999,
            5000,
            5001,
            15000,
            25000,
            750_000,
            1_005_000,
            2_250_000,
            10**12,
            12_345_678_901,
            995_000,
        ]
    ]
    refusals = []
    for _ in range(n):
        limits = limits_of(rng)
        case, day = totals(rng), totals(rng)
        model = rng.choice(["claude-opus-5-5", "claude-opus-5-5-x", "claude-test", "llama", "claude"])
        input_tokens = rng.choice([0, 1, 100, 300, 1000, 10**6])
        refusals.append(
            {
                "limits": limits.model_dump(mode="json"),
                "case": [case.hosted_tokens, case.cost_micros],
                "day": [day.hosted_tokens, day.cost_micros],
                "model": model,
                "input_tokens": input_tokens,
                "refusal": ledger.refusal(limits, case=case, day=day, model=model, input_tokens=input_tokens),
            }
        )
    limit_bodies = (HAND_LIMITS if not fuzz else []) + [limits_body(rng) for _ in range(fuzz or 300)]
    return {
        "price_for": price_for,
        "micros": micros,
        "estimates": estimates,
        "usd": usd,
        "refusals": refusals,
        "limits": [limits_case(t) for t in limit_bodies],
        "keys": [key_case(t) for t in HAND_KEYS],
    }


# --- the Claude schema transform -----------------------------------------------------------------


class Color(BaseModel):
    name: Literal["red", "green"]
    hex: str = Field(pattern=r"^#[0-9a-f]{6}$", description="Hex code")


class Thing(BaseModel):
    """A thing with every kind of field."""

    title: str = Field(min_length=1, max_length=80)
    count: int = Field(ge=0, le=10, default=3)
    ratio: float | None = None
    tags: list[str] = Field(default_factory=list, max_length=5)
    one: list[int] = Field(min_length=1)
    two: list[int] = Field(min_length=2)
    when: str = Field(json_schema_extra={"format": "date-time"})
    odd: str = Field(json_schema_extra={"format": "binary"})
    colors: list[Color]
    best: Color | None = None
    extra: dict[str, int] = Field(default_factory=dict)
    flag: bool = False
    nothing: None = None
    mixed: int | str = 0
    examples: str = Field(default="x", examples=["a", 'b"c', "it's"])


class Tree(BaseModel):
    label: str
    children: list[Tree] = []


SCHEMAS: list[Any] = [
    {"type": "integer", "minimum": 1, "maximum": 10, "description": "A number"},
    {"type": "string"},
    {"type": "string", "format": "email", "maxLength": 9},
    {"type": "string", "format": "weird"},
    {"type": "array", "items": {"type": "number"}, "minItems": 0},
    {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 4, "uniqueItems": True},
    {"type": "array", "minItems": 1},
    {"type": "object"},
    {"type": "object", "additionalProperties": {"type": "integer"}, "required": []},
    {"oneOf": [{"type": "string"}, {"type": "null"}], "default": None},
    {"allOf": [{"$ref": "#/$defs/A"}], "$defs": {"A": {"type": "boolean", "const": True}}},
    {"$ref": "#/$defs/A", "$defs": {"A": {"type": "null"}}, "title": "dropped"},
    {"anyOf": [], "description": "empty"},
    {"type": "number", "enum": [1.5, 2], "x-nested": {"a": [1, None, False, "q'"], "b": {"c": 1e-07}}},
    {"type": "number", "title": "T", "description": "D", "default": 1e16, "examples": [0.1, -0.0, 1e300]},
    {"description": "no type"},
    {"type": "string", "default": "tab\there\nnew \\ 'q' \"d\" é \u0007 \u200b 🙂"},
    {"type": "integer", "default": 'only"double'},
    {"type": "integer", "default": "both'and\""},
]


def sort_keys(value: Any) -> Any:
    return json.loads(json.dumps(value, sort_keys=True))


def schema_fixture() -> list[dict[str, Any]]:
    out = []
    for item in [Person, Color, Thing, Tree, *SCHEMAS]:
        schema = item.model_json_schema() if isinstance(item, type) else item
        schema = sort_keys(schema)  # a Rust `Value` has its keys sorted; Python keeps them in order
        try:
            out.append({"schema": schema, "transformed": transform_schema(schema)})
        except ValueError as exc:
            out.append({"schema": schema, "error": str(exc)})
    return out


# --- Claude --------------------------------------------------------------------------------------


class Person(BaseModel):
    name: str
    age: int


PERSON_SCHEMA = Person.model_json_schema()
SENT_HEADERS = ("x-api-key", "anthropic-version", "anthropic-beta", "content-type", "accept")


def png(rgba: bool) -> bytes:
    img = Image.new("RGBA" if rgba else "RGB", (40, 30), (10, 200, 30, 128) if rgba else (10, 200, 30))
    buf = io.BytesIO()
    img.save(buf, "PNG")
    return buf.getvalue()


def message(content: list[dict[str, Any]], stop: str | None = "end_turn", **extra: Any) -> dict[str, Any]:
    body = {
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-opus-5-5",
        "content": content,
        "stop_reason": stop,
        "stop_sequence": None,
        "usage": {"input_tokens": 12, "output_tokens": 3},
    }
    body.update(extra)
    return body


def text(t: str) -> dict[str, str]:
    return {"type": "text", "text": t}


def ok(body: Any, status: int = 200, headers: dict[str, str] | None = None) -> dict[str, Any]:
    return {"status": status, "headers": headers or {}, "body": json.dumps(body)}


def err(status: int, headers: dict[str, str] | None = None, body: str | None = None) -> dict[str, Any]:
    default = json.dumps({"type": "error", "error": {"type": "x", "message": "nope"}})
    return {"status": status, "headers": headers or {}, "body": default if body is None else body}


PERSON_OK = text('{"name": "Ada", "age": 36}')

CLAUDE_CASES: list[dict[str, Any]] = [
    {"name": "complete", "responses": [ok(message([text("hi")]))]},
    {
        "name": "complete-no-system",
        "prompt": {"system": "", "user": "U"},
        "responses": [ok(message([text("x")]))],
    },
    {
        "name": "complete-joined",
        "responses": [
            ok(message([text("a"), {"type": "thinking", "thinking": "t", "signature": "s"}, text("b")]))
        ],
    },
    {
        "name": "complete-no-fallback",
        "config": {"refusal_fallback": False},
        "responses": [ok(message([text("x")]))],
    },
    {
        "name": "complete-effort-max-tokens",
        "config": {"effort": "low", "max_tokens": 500},
        "responses": [ok(message([text("x")]))],
    },
    {"name": "complete-call-max-tokens", "call": {"max_tokens": 77}, "responses": [ok(message([text("x")]))]},
    {
        "name": "complete-call-max-tokens-zero",
        "call": {"max_tokens": 0},
        "responses": [ok(message([text("x")]))],
    },
    {"name": "fallback-model", "responses": [ok(message([text("ok")], model="claude-opus-4-8"))]},
    {"name": "empty-model", "responses": [ok(message([text("ok")], model=""))]},
    {"name": "null-model", "responses": [ok(message([text("ok")], model=None))]},
    {
        "name": "cache-usage",
        "responses": [
            ok(
                message(
                    [text("ok")],
                    usage={
                        "input_tokens": 10,
                        "output_tokens": 2,
                        "cache_creation_input_tokens": 5,
                        "cache_read_input_tokens": 7,
                    },
                )
            )
        ],
    },
    {
        "name": "cache-usage-null",
        "responses": [
            ok(
                message(
                    [text("ok")],
                    usage={
                        "input_tokens": 10,
                        "output_tokens": 2,
                        "cache_creation_input_tokens": None,
                        "cache_read_input_tokens": None,
                    },
                )
            )
        ],
    },
    {
        "name": "refusal",
        "responses": [
            ok(
                message(
                    [],
                    stop="refusal",
                    stop_details={"type": "refusal", "category": "cyber", "explanation": ""},
                )
            )
        ],
    },
    {"name": "refusal-no-details", "responses": [ok(message([text("no")], stop="refusal"))]},
    {
        "name": "refusal-null-category",
        "responses": [ok(message([], stop="refusal", stop_details={"type": "refusal", "category": None}))],
    },
    {"name": "max-tokens", "responses": [ok(message([text("par")], stop="max_tokens"))]},
    {"name": "pause-turn", "responses": [ok(message([text("p")], stop="pause_turn"))]},
    {"name": "null-stop", "responses": [ok(message([text("p")], stop=None))]},
    {"name": "structured", "method": "structured", "responses": [ok(message([PERSON_OK]))]},
    {
        "name": "structured-system",
        "method": "structured",
        "prompt": {"system": "", "user": "U"},
        "config": {"refusal_fallback": False},
        "responses": [ok(message([PERSON_OK]))],
    },
    {
        "name": "structured-invalid",
        "method": "structured",
        "responses": [ok(message([text('{"name": "Ada"}')]))],
    },
    {"name": "structured-not-json", "method": "structured", "responses": [ok(message([text("Ada is 36")]))]},
    {"name": "structured-empty-text", "method": "structured", "responses": [ok(message([text("")]))]},
    {"name": "structured-no-text", "method": "structured", "responses": [ok(message([]))]},
    {
        "name": "structured-second-invalid",
        "method": "structured",
        "responses": [ok(message([PERSON_OK, text("{}")]))],
    },
    {
        "name": "structured-two-valid",
        "method": "structured",
        "responses": [ok(message([PERSON_OK, text('{"name": "Bo", "age": 2}')]))],
    },
    {
        "name": "structured-max-tokens-valid",
        "method": "structured",
        "responses": [ok(message([PERSON_OK], stop="max_tokens"))],
    },
    {
        "name": "structured-max-tokens-cut",
        "method": "structured",
        "responses": [ok(message([text('{"name": "A')], stop="max_tokens"))],
    },
    {
        "name": "structured-refusal-empty",
        "method": "structured",
        "responses": [ok(message([], stop="refusal"))],
    },
    {
        "name": "structured-refusal-text",
        "method": "structured",
        "responses": [ok(message([text("I can't")], stop="refusal"))],
    },
    {"name": "error-400", "responses": [err(400)]},
    {"name": "error-401", "responses": [err(401)]},
    {"name": "error-403", "responses": [err(403)]},
    {"name": "error-404", "responses": [err(404)]},
    {"name": "error-413", "responses": [err(413)]},
    {"name": "error-422", "responses": [err(422)]},
    {"name": "error-418", "responses": [err(418)]},
    {"name": "error-409-retried", "responses": [err(409), err(409), err(409)]},
    {"name": "error-408-retried", "responses": [err(408), err(408), err(408)]},
    {"name": "error-429-retried", "responses": [err(429, {"retry-after": "7"})] * 3},
    {"name": "error-429-float", "responses": [err(429, {"retry-after": "1.5"})] * 3},
    {"name": "error-429-junk", "responses": [err(429, {"retry-after": "soon"})] * 3},
    {"name": "error-429-ms", "responses": [err(429, {"retry-after-ms": "250"})] * 3},
    {"name": "error-429-none", "responses": [err(429)] * 3},
    {"name": "error-429-spaces", "responses": [err(429, {"retry-after": " 3 "})] * 3},
    {"name": "error-429-underscore", "responses": [err(429, {"retry-after": "1_0"})] * 3},
    {"name": "error-429-then-ok", "responses": [err(429, {"retry-after": "0"}), ok(message([text("late")]))]},
    {"name": "error-500", "responses": [err(500)] * 3},
    {"name": "error-529", "responses": [err(529)] * 3},
    {"name": "error-503-then-ok", "responses": [err(503), err(503), ok(message([text("third")]))]},
    {"name": "error-400-should-retry", "responses": [err(400, {"x-should-retry": "true"})] * 3},
    {"name": "error-500-should-not-retry", "responses": [err(500, {"x-should-retry": "false"})]},
    {"name": "error-500-not-json", "responses": [err(500, body="<html>oops</html>")] * 3},
    {"name": "error-201", "responses": [ok(message([text("created")]), status=201)]},
    {
        "name": "ok-not-json",
        "responses": [{"status": 200, "headers": {"content-type": "text/plain"}, "body": "hello"}],
    },
    {
        "name": "ok-json-not-object",
        "responses": [{"status": 200, "headers": {"content-type": "application/json"}, "body": "[1, 2]"}],
    },
    {
        "name": "ok-missing-content",
        "responses": [
            ok(
                {
                    "type": "message",
                    "model": "m",
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 1, "output_tokens": 1},
                }
            )
        ],
    },
    {
        "name": "ok-missing-usage",
        "responses": [
            ok({"type": "message", "model": "m", "stop_reason": "end_turn", "content": [text("x")]})
        ],
    },
    {
        "name": "secret-in-prompt",
        "secrets": ["hunter2-secret"],
        "prompt": {"system": "", "user": "pw hunter2-secret"},
        "responses": [],
    },
    {
        "name": "secret-in-label",
        "secrets": ["hunter2-secret"],
        "images": [["photo hunter2-secret", False]],
        "responses": [],
    },
    {
        "name": "images",
        "images": [["the subject", False], ["a crop", True]],
        "responses": [ok(message([text("seen")]))],
    },
    {
        "name": "images-structured",
        "method": "structured",
        "images": [["only", False]],
        "responses": [ok(message([PERSON_OK]))],
    },
]


def claude_case(case: dict[str, Any]) -> dict[str, Any]:
    responses = list(case["responses"])
    seen: list[dict[str, Any]] = []

    def handler(request: httpx2.Request) -> httpx2.Response:
        seen.append(
            {
                "method": request.method,
                "url": str(request.url),
                "headers": {h: request.headers[h] for h in SENT_HEADERS if h in request.headers},
                "json": json.loads(request.content),
            }
        )
        r = responses.pop(0)
        return httpx2.Response(r["status"], headers=r["headers"], content=r["body"].encode())

    client = AsyncAnthropic(
        api_key="sk-ant-test",
        base_url="https://api.anthropic.com",
        http_client=httpx2.AsyncClient(transport=httpx2.MockTransport(handler)),
        max_retries=2,
    )
    client._sleep_for_retry = _no_sleep  # type: ignore[method-assign]  # pyright: ignore[reportAttributeAccessIssue]
    config = {"effort": "high", "max_tokens": 16000, "refusal_fallback": True} | case.get("config", {})
    provider = ClaudeProvider(
        api_key="sk-ant-test",
        model="claude-opus-5-5",
        route=ResolvedRoute(label="direct", proxy=None),
        secrets=frozenset(case.get("secrets", [])),
        client=client,
        **config,
    )
    parts = case.get("prompt", {"system": "Be brief.", "user": "Say hi."})
    images = [prepare_image(png(rgba), label=label) for label, rgba in case.get("images", [])]
    prompt = RenderedPrompt(id="test.v1", system=parts["system"], user=parts["user"], images=tuple(images))
    method = case.get("method", "complete")
    call = case.get("call", {})

    async def run() -> dict[str, Any]:
        try:
            if method == "complete":
                out = await provider.complete(prompt, **call)
                return {
                    "ok": {
                        "text": out.text,
                        "provenance": out.provenance.as_dict(),
                        "usage": [out.usage.input_tokens, out.usage.output_tokens],
                    }
                }
            s = await provider.structured(prompt, Person, **call)
            return {
                "ok": {
                    "data": s.data.model_dump(mode="json"),
                    "provenance": s.provenance.as_dict(),
                    "usage": [s.usage.input_tokens, s.usage.output_tokens],
                }
            }
        except Exception as exc:
            return {"error": error_of(exc)}

    outcome = asyncio.run(run())
    verdicts = {}
    for r in case["responses"]:
        try:
            body = json.loads(r["body"])
        except ValueError:
            continue
        if isinstance(body, dict):
            for block in body.get("content") or []:
                if block.get("type") == "text":
                    try:
                        Person.model_validate_json(block["text"])
                        verdicts[block["text"]] = True
                    except ValidationError:
                        verdicts[block["text"]] = False
    return {
        "name": case["name"],
        "config": config,
        "method": method,
        "call": call,
        "secrets": case.get("secrets", []),
        "prompt": parts,
        "images": [[label, rgba] for label, rgba in case.get("images", [])],
        "responses": case["responses"],
        "requests": seen,
        "verdicts": verdicts,
        "outcome": outcome,
    }


async def _no_sleep(**_kwargs: Any) -> None:
    return None


def retry_after_fixture() -> list[dict[str, Any]]:
    client = AsyncAnthropic(api_key="k", base_url="https://api.anthropic.com")
    out = []
    for headers in [
        {},
        {"retry-after": "7"},
        {"retry-after": "1.5"},
        {"retry-after": " 2 "},
        {"retry-after": "1_5"},
        {"retry-after": "-3"},
        {"retry-after": "1e2"},
        {"retry-after": "soon"},
        {"retry-after-ms": "250"},
        {"retry-after-ms": "x", "retry-after": "4"},
        {"retry-after-ms": "-5", "retry-after": "4"},
        {"retry-after-ms": "0"},
        {"retry-after-ms": "1e3"},
        {"retry-after": "Infinity"},
    ]:
        value = client._parse_retry_after_header(httpx2.Headers(headers))  # pyright: ignore[reportPrivateUsage]
        out.append(
            {
                "headers": headers,
                "seconds": value
                if value is None or (value == value and abs(value) != float("inf"))
                else str(value),
            }
        )
    return out


# --- Ollama --------------------------------------------------------------------------------------


def chat(content: Any, **extra: Any) -> dict[str, Any]:
    body: dict[str, Any] = {
        "model": "llama3.1:8b",
        "message": {"role": "assistant", "content": content},
        "done": True,
        "done_reason": "stop",
        "prompt_eval_count": 20,
        "eval_count": 4,
    }
    body.update(extra)
    return body


OLLAMA_CASES: list[dict[str, Any]] = [
    {"name": "complete", "responses": [ok(chat("hello"))]},
    {"name": "complete-no-system", "prompt": {"system": "", "user": "U"}, "responses": [ok(chat("x"))]},
    {"name": "complete-call-max-tokens", "call": {"max_tokens": 9}, "responses": [ok(chat("x"))]},
    {"name": "complete-call-max-tokens-zero", "call": {"max_tokens": 0}, "responses": [ok(chat("x"))]},
    {
        "name": "config",
        "config": {"max_tokens": 1000, "num_ctx": 4096, "url": "http://ollama:11434///"},
        "responses": [ok(chat("x"))],
    },
    {"name": "other-model", "responses": [ok(chat("x", model="llama3.2"))]},
    {"name": "empty-model", "responses": [ok(chat("x", model=""))]},
    {"name": "number-model", "responses": [ok(chat("x", model=123))]},
    {"name": "no-counts", "responses": [ok({"message": {"content": "x"}})]},
    {"name": "length", "responses": [ok(chat("{}", done_reason="length"))]},
    {"name": "no-message", "responses": [ok({"model": "m"})]},
    {"name": "message-not-object", "responses": [ok({"message": "hi"})]},
    {"name": "content-not-string", "responses": [ok(chat(["x"]))]},
    {"name": "structured", "method": "structured", "responses": [ok(chat('{"name": "Ada", "age": 36}'))]},
    {"name": "structured-invalid", "method": "structured", "responses": [ok(chat('{"name": 1}'))]},
    {"name": "structured-not-json", "method": "structured", "responses": [ok(chat("nope"))]},
    {
        "name": "structured-length",
        "method": "structured",
        "responses": [ok(chat('{"name": "Ada", "age": 36}', done_reason="length"))],
    },
    {
        "name": "embed",
        "method": "embed",
        "texts": ["a", "b"],
        "responses": [ok({"embeddings": [[0.1, 0.2], [0.3, 0.4]]})],
    },
    {"name": "embed-empty", "method": "embed", "texts": [], "responses": []},
    {
        "name": "embed-wrong-count",
        "method": "embed",
        "texts": ["a", "b"],
        "responses": [ok({"embeddings": [[0.1]]})],
    },
    {"name": "embed-missing", "method": "embed", "texts": ["a"], "responses": [ok({})]},
    {"name": "embed-null", "method": "embed", "texts": ["a"], "responses": [ok({"embeddings": None})]},
    {"name": "embed-404", "method": "embed", "texts": ["a"], "responses": [err(404)]},
    {"name": "error-404", "responses": [err(404, body='{"error": "model not found"}')]},
    {"name": "error-400", "responses": [err(400)]},
    {"name": "error-500", "responses": [err(500)]},
    {"name": "error-302", "responses": [err(302)]},
    {"name": "not-json", "responses": [{"status": 200, "headers": {}, "body": "oops"}]},
    {"name": "json-list", "responses": [{"status": 200, "headers": {}, "body": "[1]"}]},
    {
        "name": "json-utf8-bom",
        "responses": [{"status": 200, "headers": {}, "body": "\ufeff" + json.dumps(chat("bom"))}],
    },
    {
        "name": "secret-in-system",
        "secrets": ["hunter2-secret"],
        "prompt": {"system": "hunter2-secret", "user": "x"},
        "responses": [],
    },
    {"name": "too-long", "config": {"max_tokens": 100, "num_ctx": 105}, "responses": []},
    {
        "name": "just-fits",
        "config": {"max_tokens": 100, "num_ctx": 106},
        "prompt": {"system": "", "user": "x" * 18},
        "responses": [ok(chat("x"))],
    },
    {
        "name": "context-smaller-than-output",
        "config": {"max_tokens": 100, "num_ctx": 50},
        "prompt": {"system": "", "user": ""},
        "responses": [ok(chat("x"))],
    },
    {"name": "images-no-vision", "images": [["subject", False]], "responses": []},
    {
        "name": "images",
        "config": {"vision_model": "llava"},
        "images": [["subject", False], ["crop", True]],
        "responses": [ok(chat("seen", model="llava"))],
    },
    {
        "name": "images-structured",
        "method": "structured",
        "config": {"vision_model": "llava"},
        "images": [["one", False]],
        "prompt": {"system": "", "user": "U"},
        "responses": [ok(chat('{"name": "Ada", "age": 36}'))],
    },
]


def ollama_case(case: dict[str, Any]) -> dict[str, Any]:
    responses = list(case["responses"])
    seen: list[dict[str, Any]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        seen.append({"method": request.method, "url": str(request.url), "json": json.loads(request.content)})
        r = responses.pop(0)
        return httpx.Response(r["status"], headers=r["headers"], content=r["body"].encode())

    config = {
        "url": "http://ollama:11434/",
        "max_tokens": 16000,
        "num_ctx": 32768,
        "vision_model": None,
    } | case.get("config", {})
    provider = OllamaProvider(
        url=config["url"],
        model="llama3.1:8b",
        embed_model="nomic-embed-text",
        vision_model=config["vision_model"],
        secrets=frozenset(case.get("secrets", [])),
        max_tokens=config["max_tokens"],
        num_ctx=config["num_ctx"],
        client=httpx.AsyncClient(transport=httpx.MockTransport(handler)),
    )
    parts = case.get("prompt", {"system": "Be brief.", "user": "Say hi."})
    images = [prepare_image(png(rgba), label=label) for label, rgba in case.get("images", [])]
    prompt = RenderedPrompt(id="test.v1", system=parts["system"], user=parts["user"], images=tuple(images))
    method = case.get("method", "complete")
    call = case.get("call", {})

    async def run() -> dict[str, Any]:
        try:
            if method == "complete":
                out = await provider.complete(prompt, **call)
                return {
                    "ok": {
                        "text": out.text,
                        "provenance": out.provenance.as_dict(),
                        "usage": [out.usage.input_tokens, out.usage.output_tokens],
                    }
                }
            if method == "embed":
                return {"ok": {"embeddings": await provider.embed(case["texts"])}}
            s = await provider.structured(prompt, Person, **call)
            return {
                "ok": {
                    "data": s.data.model_dump(mode="json"),
                    "provenance": s.provenance.as_dict(),
                    "usage": [s.usage.input_tokens, s.usage.output_tokens],
                }
            }
        except Exception as exc:
            return {"error": error_of(exc)}

    outcome = asyncio.run(run())
    verdicts = {}
    for r in case["responses"]:
        try:
            body = json.loads(r["body"].lstrip("\ufeff"))
        except ValueError:
            continue
        content = (
            body.get("message", {}).get("content")
            if isinstance(body, dict) and isinstance(body.get("message"), dict)
            else None
        )
        if isinstance(content, str):
            try:
                Person.model_validate_json(content)
                verdicts[content] = True
            except ValidationError:
                verdicts[content] = False
    return {
        "name": case["name"],
        "config": config,
        "method": method,
        "call": call,
        "texts": case.get("texts"),
        "secrets": case.get("secrets", []),
        "prompt": parts,
        "images": [[label, rgba] for label, rgba in case.get("images", [])],
        "input_chars": provider.input_chars,
        "responses": case["responses"],
        "requests": seen,
        "verdicts": verdicts,
        "outcome": outcome,
    }


# --- main ----------------------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--fuzz", type=int, default=0)
    parser.add_argument("--seed", type=int, default=20261218)
    parser.add_argument("--out", type=Path, default=OUT)
    args = parser.parse_args()
    rng = random.Random(args.seed)  # noqa: S311 (seeded test data)
    out: Path = args.out
    files: dict[str, Any] = {
        "prompts.json": prompts_fixture(rng, args.fuzz),
        "guard.json": guard_fixture(rng, args.fuzz),
        "ledger.json": ledger_fixture(rng, args.fuzz),
    }
    if not args.fuzz:
        files["schema.json"] = schema_fixture()
        files["claude.json"] = {
            "person_schema": PERSON_SCHEMA,
            "png": {
                "rgb": base64.b64encode(png(False)).decode(),
                "rgba": base64.b64encode(png(True)).decode(),
            },
            "cases": [claude_case(c) for c in CLAUDE_CASES],
            "retry_after": retry_after_fixture(),
        }
        files["ollama.json"] = {
            "person_schema": PERSON_SCHEMA,
            "cases": [ollama_case(c) for c in OLLAMA_CASES],
        }
    same = all([write(out, name, data, args.check) for name, data in files.items()])
    return 0 if same else 1


if __name__ == "__main__":
    sys.exit(main())
