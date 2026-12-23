"""scripts/run_canaries.py (08 §5): which adapters have canaries, how cargo's output becomes an
outcome, and when the run alerts."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from types import ModuleType

import pytest


def _script() -> ModuleType:
    path = Path(__file__).parents[2] / "scripts" / "run_canaries.py"
    spec = importlib.util.spec_from_file_location("run_canaries", path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules["run_canaries"] = module  # dataclasses look the module up by name
    spec.loader.exec_module(module)
    return module


RC = _script()
AT = "2026-10-10T03:00:00+00:00"


CANARY = RC.Canary("x", "heimdall-adapter-x", ["adapter"], ["canary_photo", "canary_page"])


def test_every_adapter_has_a_canary() -> None:
    adapters = {
        path.name.removeprefix("heimdall-adapter-").replace("-", "_")
        for path in (RC.ROOT / "adapters").glob("heimdall-adapter-*")
    }
    # The AI adapters are measured by `heimdall ai-eval` (08 §6). `ai_geolocate`'s live run costs money,
    # so it is started by hand (`heimdall-worker`'s tests/geolocate.rs). The others ask no outside source.
    ai = {
        "ai_columns",
        "ai_extract",
        "ai_geolocate",
        "ai_investigate",
        "ai_scene_change",
        "ai_suggest",
        "ai_summary",
    }
    without = {
        "demo_geolocate",
        "geo_compare",
        "geo_suncalc",
        "geo_tiles",
        "inv_phone",
        "media_c2pa",
        "media_transcribe",
        "media_watch",
    }
    assert adapters - set(RC.discover()) <= ai | without


def test_discover_finds_only_live_tests(tmp_path: Path) -> None:
    live = '#[tokio::test]\n#[ignore = "live: example.com"]\nasync fn canary_{0}() {{}}\n'
    for path, body in (
        (
            "adapters/heimdall-adapter-a-live/tests/adapter.rs",
            "#[test]\nfn offline() {}\n" + live.format("a"),
        ),
        ("adapters/heimdall-adapter-b-offline/tests/adapter.rs", '#[test]\n#[ignore = "slow"]\nfn b() {}\n'),
        ("crates/heimdall-adapters/tests/c_browser.rs", live.format("c1") + live.format("c2")),
    ):
        (tmp_path / path).parent.mkdir(parents=True, exist_ok=True)
        (tmp_path / path).write_text(body)
    assert RC.discover(tmp_path) == {
        "a_live": RC.Canary("a_live", "heimdall-adapter-a-live", ["adapter"], ["canary_a"]),
        "c_browser": RC.Canary("c_browser", "heimdall-adapters", ["c_browser"], ["canary_c1", "canary_c2"]),
    }


def test_a_canary_without_its_key_is_skipped(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    source = tmp_path / "adapters/heimdall-adapter-keyed/tests/adapter.rs"
    source.parent.mkdir(parents=True)
    keyed = '#[tokio::test]\n#[ignore = "live: x.test; needs HEIMDALL_ADAPTER__KEYED__ID and __KEY"]\n'
    source.write_text(keyed + "async fn canary_draw() {}\n")
    monkeypatch.delenv("HEIMDALL_ADAPTER__KEYED__ID", raising=False)
    canary = RC.discover(tmp_path)["keyed"]
    monkeypatch.setattr(RC.subprocess, "run", lambda *a, **k: pytest.fail("nothing to run"))
    skipped = RC.run_one(canary, 1)
    assert (skipped.status, skipped.message) == ("skipped", "not set: HEIMDALL_ADAPTER__KEYED__ID")
    assert RC.exit_code([skipped], []) == 0

    # The tests that need no account still run, and all of them once the setting is there.
    source.write_text(source.read_text() + '#[ignore = "live: x.test"]\nfn canary_search() {}\n')
    canary = RC.discover(tmp_path)["keyed"]
    assert canary.runnable({}).tests == ["canary_search"]
    assert canary.runnable({"HEIMDALL_ADAPTER__KEYED__ID": "me"}).tests == ["canary_draw", "canary_search"]


def test_command_names_the_live_tests() -> None:
    assert CANARY.command() == [
        "cargo", "test", "--locked", "--package", "heimdall-adapter-x", "--test", "adapter",
        "--", "--ignored", "--exact", "--nocapture", "--test-threads=1", "canary_photo", "canary_page",
    ]  # fmt: skip
    assert CANARY.command(build_only=True)[-1] == "--no-run"


def test_outcomes_from_cargos_output() -> None:
    ok = "test canary_photo ... ok\ntest canary_page ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored;\n"
    passed = RC.outcome_from_output(CANARY, ok, 0, AT, 1500)
    assert (passed.status, passed.message, passed.duration_ms) == ("passed", None, 1500)

    bad = (
        "test canary_photo ... \n"
        "thread 'canary_photo' (77) panicked at crates/x.rs:12:5:\n"
        "0 pages contain the image;\n  screenshot in /tmp/a\n"
        "note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n"
        "FAILED\ntest canary_page ... ok\n\nfailures:\n    canary_photo\n\n"
        "test result: FAILED. 1 passed; 1 failed; 0 ignored;\n"
    )
    failed = RC.outcome_from_output(CANARY, bad, 101, AT, 10)
    assert failed.status == "failed"
    assert failed.message == "canary_photo: 0 pages contain the image; screenshot in /tmp/a"

    none = RC.outcome_from_output(CANARY, "test result: ok. 0 passed; 0 failed;\n", 0, AT, 10)
    assert (none.status, none.message) == ("failed", "0 of 2 live tests ran")
    crashed = RC.outcome_from_output(CANARY, "error: linking failed", 101, AT, 10)
    assert (crashed.status, crashed.message) == ("failed", "cargo test exited with 101")
    long = RC.outcome_from_output(CANARY, bad.replace("0 pages", "x" * 900), 101, AT, 10)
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

    def fake_run(canary: RC.Canary, timeout_s: int) -> object:
        ran.append(canary.adapter)
        return RC.Outcome(canary.adapter, "failed", AT, 10, "boom")

    monkeypatch.setattr(RC, "build", lambda canaries: True)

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
    assert RC.record_command("local", Path())[-4:] == ["heimdall-cli", "--", "canaries", "record"]
    assert RC.record_command("none", Path()) is None
