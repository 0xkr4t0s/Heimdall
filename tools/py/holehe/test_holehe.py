# SPDX-License-Identifier: GPL-3.0-or-later
"""The holehe CLI on the real library, with the sites played by httpx's mock transport.

In the locked environment (CI's `envs` job); skipped where holehe isn't installed:
VIRTUAL_ENV=env uv pip install --require-hashes -r tools/py/holehe/requirements.txt && uv pip install pytest
env/bin/python -m pytest tools/py/holehe
"""

from __future__ import annotations

import json
import subprocess
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

pytest.importorskip("holehe")

import heimdall_holehe as cli
import httpx
import trio
from holehe.core import get_functions, import_submodules

CLI = Path(cli.__file__)
ADDRESS, CONTROL = "alice@example.com", "zz9x8c7v6@example.com"


def look_up(
    sites: dict[str, cli.Check],
    answer: Callable[[httpx.Request], httpx.Response],
    control: str | None = CONTROL,
) -> tuple[dict[str, dict[str, Any]], dict[str, int]]:
    lines: list[dict[str, Any]] = []

    async def run() -> dict[str, int]:
        options = {"transport": httpx.MockTransport(answer)}
        return await cli.look_up(sites, ADDRESS, control, concurrency=5, emit=lines.append, options=options)

    tally = trio.run(run)
    return {line["site"]: line for line in lines}, tally


def test_inv004_a_hit_is_kept_only_when_the_site_denies_the_control_address() -> None:
    def answer(request: httpx.Request) -> httpx.Response:
        if request.url.host == "api.twitter.com":
            return httpx.Response(200, json={"taken": request.url.params["email"] == ADDRESS})
        if request.url.host == "api.accounts.firefox.com":
            return httpx.Response(200, json={"exists": True})  # to anyone
        return httpx.Response(200, json={"exists": False})

    checks = cli.checks(loud=False)
    sites = {name: checks[name] for name in ("twitter", "firefox", "office365", "docker")}
    found, tally = look_up(sites, answer)
    assert (found["twitter"]["status"], found["twitter"]["control"]) == ("registered", "not_registered")
    assert found["twitter"]["domain"] == "twitter.com"
    assert found["firefox"]["status"] == "unreliable"
    assert found["docker"]["status"] == "not_registered"
    assert "control" not in found["docker"]
    assert tally["requests"] == tally["answered"] >= 6

    alone, _ = look_up({"firefox": checks["firefox"]}, answer, control=None)
    assert alone["firefox"]["status"] == "registered"
    assert "control" not in alone["firefox"]


def test_refusals_and_broken_pages_are_unanswered_not_a_no() -> None:
    checks = cli.checks(loud=False)
    sites = {name: checks[name] for name in ("docker", "github", "twitter")}
    refused, _ = look_up(sites, lambda _: httpx.Response(403, text="no"))
    assert {line["status"] for line in refused.values()} == {"unanswered"}
    assert refused["github"]["error"] == "IndexError"
    assert refused["docker"]["http"] == [403]


def test_no_route_gives_no_answers() -> None:
    def down(request: httpx.Request) -> httpx.Response:
        raise httpx.ConnectError("proxy http://user:secret@gluetun:8888 refused", request=request)

    found, tally = look_up(cli.checks(loud=False), down)
    assert len(found) > 100
    assert {line["status"] for line in found.values()} == {"unanswered"}
    assert tally["answered"] == 0
    assert "secret" not in json.dumps(found)


def test_plain_http_answers_do_not_count_as_a_working_route() -> None:
    sites = {"blackworldforum": cli.checks(loud=False)["blackworldforum"]}
    _, tally = look_up(sites, lambda _: httpx.Response(502))
    assert tally["requests"] > 0
    assert tally["answered"] == 0


def test_loud_checks_run_only_when_asked_for() -> None:
    known = {f.__name__ for f in get_functions(import_submodules("holehe.modules"))}
    assert known >= cli.LOUD | cli.BROKEN  # a new holehe renamed none of them
    assert set(cli.checks(loud=False)) == known - cli.LOUD - cli.BROKEN
    assert set(cli.checks(loud=True, skip=frozenset({"gravatar"}))) == known - cli.BROKEN - {"gravatar"}


def test_every_password_recovery_check_is_loud() -> None:
    package = Path(sys.modules["holehe"].__file__ or "").parent / "modules"
    recovery = {p.stem for p in package.glob("*/*.py") if "password recovery" in p.read_text("utf-8")}
    assert recovery
    assert recovery <= cli.LOUD | cli.BROKEN


def run(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(CLI), *args], capture_output=True, text=True, check=False
    )


def test_the_command_line() -> None:
    assert run("--version").stdout == "holehe 1.61\n"
    for bad in ('a"b@example.com', "a b@example.com", "nobody", ""):
        assert run("--", bad).returncode == 2
    assert run("--timeout", "0", ADDRESS).returncode == 2
