"""The transcription CLI (card R24): parity with the Python reference engine, and the real library.

    uv run --no-project --python 3.12 --with pytest --with numpy==2.5.3 pytest tools/py

The parity test runs `heimdall_transcribe.main` on the cases of `stub_whisper.py` and compares with
what the reference engine printed (`fixtures/engine_cases.json`, from
`scripts/rust_parity/transcribe_fixtures.py`). The tests under "the real library" run the CLI as the
tools image does (`python -I`) on its locked environment; they skip when faster-whisper isn't
installed. A real transcription needs a model, so it runs only when `HEIMDALL_TEST_WHISPER_MODEL`
names one (CI downloads Whisper tiny, as the backend job does).
"""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

HERE = Path(__file__).resolve().parent
CLI = HERE / "heimdall_transcribe.py"
FIXTURES = HERE / "fixtures" / "engine_cases.json"


def _load(path: Path, name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


stub = _load(HERE / "stub_whisper.py", "stub_whisper")
cli = _load(CLI, "heimdall_transcribe")
EXPECTED = {case["name"]: case for case in json.loads(FIXTURES.read_text(encoding="utf-8"))}


@pytest.fixture(scope="module")
def audio_dir(tmp_path_factory: pytest.TempPathFactory) -> Path:
    directory = tmp_path_factory.mktemp("audio")
    stub.write_audio(directory)
    return directory


def test_every_case_has_a_fixture() -> None:
    assert [name for name, _, _ in stub.CASES] == list(EXPECTED)


@pytest.mark.parametrize(("name", "argv", "fail"), stub.CASES, ids=[c[0] for c in stub.CASES])
def test_ai005_cli_matches_the_python_engine(
    name: str, argv: list[str], fail: str | None, audio_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(audio_dir)
    got = {"name": name, "argv": argv, **stub.run_case(cli.main, argv, fail)}
    assert json.loads(json.dumps(got)) == EXPECTED[name]


def test_fixture_covers_output_and_errors() -> None:
    """The fixture holds real output, not only exits: segments, each error kind, a usage error."""
    printed = [line for case in EXPECTED.values() for line in case["stdout"]]
    lines = [json.loads(line) for line in printed if line.startswith("{")]
    kinds = {line.get("kind") for line in lines if line["type"] == "error"}
    assert kinds == {"language", "audio"}
    assert sum(line["type"] == "segment" for line in lines) > 20
    assert EXPECTED["no_arguments"]["exit"] == 2 and EXPECTED["model_load_fails"]["exit"] == 1
    assert EXPECTED["version"]["stdout"] == ["faster-whisper 1.2.1 (ctranslate2 4.8.2)"]


# ---- the real library, as the tools image runs it ----

real = pytest.mark.skipif(
    importlib.util.find_spec("faster_whisper") is None, reason="faster-whisper is not installed here"
)


def _run(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(CLI), *args], capture_output=True, text=True, check=False, timeout=120
    )


@real
def test_version_names_the_pinned_library() -> None:
    out = _run("--version")
    assert out.returncode == 0 and out.stdout.startswith("faster-whisper 1.2.1 (ctranslate2 4.8.2)")


@real
def test_errors_come_before_any_model_is_loaded(audio_dir: Path, tmp_path: Path) -> None:
    out = _run("--model", str(tmp_path), "--language", "xx", str(audio_dir / "speech.wav"))
    assert out.returncode == 2 and json.loads(out.stdout)["kind"] == "language"
    out = _run("--model", str(tmp_path), str(audio_dir / "audio.ogg"))
    assert out.returncode == 2 and json.loads(out.stdout)["kind"] == "audio"


@real
def test_an_empty_model_dir_fails_without_downloading(audio_dir: Path, tmp_path: Path) -> None:
    out = _run("--model", str(tmp_path), str(audio_dir / "speech.wav"))
    assert out.returncode == 1 and out.stdout == ""


@real
@pytest.mark.skipif(not os.environ.get("HEIMDALL_TEST_WHISPER_MODEL"), reason="no Whisper model here")
def test_ai005_a_real_model_transcribes(audio_dir: Path) -> None:
    out = _run("--model", os.environ["HEIMDALL_TEST_WHISPER_MODEL"], str(audio_dir / "speech.wav"))
    assert out.returncode == 0
    first = json.loads(out.stdout.splitlines()[0])
    assert first["type"] == "info" and first["duration"] == pytest.approx(7.3, abs=0.01)
