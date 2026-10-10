"""scripts/run_canaries.py (08 §5): which adapters have canaries, how pytest's report becomes an
outcome, and when the run alerts."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from types import ModuleType

import pytest


def _script() -> ModuleType:
    path = Path(__file__).parents[3] / "scripts" / "run_canaries.py"
    spec = importlib.util.spec_from_file_location("run_canaries", path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules["run_canaries"] = module  # dataclasses look the module up by name
    spec.loader.exec_module(module)
    return module


RC = _script()
AT = "2026-10-10T03:00:00+00:00"


def junit(*cases: str) -> str:
    return f'<testsuites><testsuite name="pytest">{"".join(cases)}</testsuite></testsuites>'


PASS = '<testcase classname="t" name="test_canary" time="1.0"/>'
FAIL = (
    '<testcase classname="t" name="test_canary_photo"><failure message="AssertionError: assert 0 &gt;= 3">'
    "trace</failure></testcase>"
)
ERROR = '<testcase classname="t" name="test_canary_setup"><error>setup\nTimeoutError: page</error></testcase>'
SKIP = '<testcase classname="t" name="test_canary_key"><skipped message="no API key"/></testcase>'


def test_every_m1_adapter_has_a_canary() -> None:
    assert set(RC.discover()) >= {
        "browser_warmup", "capture_page", "media_crop", "media_ingest", "media_keyframes",
        "media_metadata", "media_ocr", "revimg_google_lens", "revimg_yandex",
    }  # fmt: skip


def test_discover_finds_only_adapters_with_a_live_test(tmp_path: Path) -> None:
    for name, body in (
        ("a_live", "@pytest.mark.live\ndef test_canary(): ..."),
        ("b_offline", "def test(): ..."),
    ):
        (tmp_path / name).mkdir()
        (tmp_path / name / "test_adapter.py").write_text(body)
    assert RC.discover(tmp_path) == ["a_live"]


def test_outcomes_from_the_junit_report() -> None:
    passed = RC.outcome_from_junit("x", junit(PASS, SKIP), 0, AT, 1500)
    assert (passed.status, passed.message, passed.duration_ms) == ("passed", None, 1500)

    failed = RC.outcome_from_junit("x", junit(PASS, FAIL, ERROR), 1, AT, 10)
    assert failed.status == "failed"
    assert (
        failed.message
        == "test_canary_photo: AssertionError: assert 0 >= 3; test_canary_setup: TimeoutError: page"
    )

    skipped = RC.outcome_from_junit("x", junit(SKIP), 0, AT, 10)
    assert (skipped.status, skipped.message) == ("skipped", "no API key")
    empty = RC.outcome_from_junit("x", junit(), 5, AT, 10)
    assert (empty.status, empty.message) == ("skipped", "no live test ran")

    crashed = RC.outcome_from_junit("x", junit(), 3, AT, 10)
    assert (crashed.status, crashed.message) == ("failed", "pytest exited with 3")
    long = RC.outcome_from_junit("x", junit(FAIL.replace("assert 0", "x" * 900)), 1, AT, 10)
    assert len(long.message) == RC.MESSAGE_MAX


def test_record_parses_the_state_lines_and_exit_codes() -> None:
    outcomes = [RC.Outcome("a", "failed", AT, 10, "boom"), RC.Outcome("b", "passed", AT, 10)]
    echo = (
        "import json, sys\n"
        "for o in json.load(sys.stdin):\n"
        "    print(json.dumps({'adapter': o['adapter'], 'alert': o['status'] == 'failed', "
        "'consecutive_failures': 2}))"
    )
    states = RC.record(outcomes, [sys.executable, "-c", echo])
    assert states == [
        {"adapter": "a", "alert": True, "consecutive_failures": 2},
        {"adapter": "b", "alert": False, "consecutive_failures": 2},
    ]
    assert RC.exit_code(outcomes, states) == 2
    assert RC.exit_code(outcomes, []) == 1
    assert RC.exit_code(outcomes[1:], []) == 0
    with pytest.raises(RuntimeError, match="recording failed"):
        RC.record(outcomes, [sys.executable, "-c", "import sys; sys.exit(3)"])


def test_main_runs_the_named_canaries_and_alerts(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    ran: list[str] = []

    def fake_run(name: str, timeout_s: int, workdir: Path) -> object:
        ran.append(name)
        return RC.Outcome(name, "failed", AT, 10, "boom")

    monkeypatch.setattr(RC, "run_one", fake_run)
    monkeypatch.setattr(
        RC,
        "record",
        lambda outcomes, cmd: [
            {"adapter": o.adapter, "alert": True, "consecutive_failures": 2} for o in outcomes
        ],
    )
    assert RC.main(["media_ocr", "--record", "local"]) == 2
    assert ran == ["media_ocr"]
    assert "ALERT media_ocr: canary failed 2 times in a row" in capsys.readouterr().err
    assert RC.main(["media_ocr", "--record", "none"]) == 1
    with pytest.raises(SystemExit):
        RC.main(["no_such_adapter"])


def test_record_commands() -> None:
    compose = RC.record_command("compose", Path("deploy/docker-compose.yml"))
    assert compose[:4] == ["docker", "compose", "-f", "deploy/docker-compose.yml"]
    assert compose[4:] == ["exec", "-T", "api", "heimdall", "canaries", "record"]
    assert RC.record_command("local", Path()) == ["uv", "run", "heimdall", "canaries", "record"]
    assert RC.record_command("none", Path()) is None
