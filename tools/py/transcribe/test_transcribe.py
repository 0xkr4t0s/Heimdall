"""The transcription CLI (card R24): parity with the Python reference engine, and the real library.

    uv run --no-project --python 3.12 --with pytest --with numpy==2.5.3 pytest tools/py

The parity test runs `heimdall_transcribe.main` on the cases of `stub_whisper.py` and compares with
what the reference engine printed (`fixtures/engine_cases.json`, from a generator now in the history,
see `scripts/rust_parity/README.md`). The tests under "the real library" run the CLI as the tools
image does (`python -I`) on its locked environment; they skip when faster-whisper isn't installed. A
real transcription needs a model, so it runs only when `HEIMDALL_TEST_WHISPER_MODEL` names one (CI
downloads Whisper tiny).
"""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
from pathlib import Path
from types import ModuleType, SimpleNamespace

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


# ---- a language with a model of its own (ADR-0077) ----


class OwnModels:
    """faster-whisper with a general model that detects `probs`, and a Bengali one that hears words."""

    def __init__(self, probs: list[tuple[str, float]], words: list[tuple[float, float, str]]) -> None:
        self.probs, self.words, self.loaded, self.asked = probs, words, [], []
        self.speech_s = 6.0

    def install(self, monkeypatch: pytest.MonkeyPatch) -> None:
        outer = self

        class WhisperModel:
            def __init__(self, path: str, **_: object) -> None:
                self.path, self.max_length = path, 448
                outer.loaded.append(path)

            def transcribe(self, audio: object, **kwargs: object) -> tuple[object, SimpleNamespace]:
                outer.asked.append((self.path, self.max_length, kwargs))
                language, share = max(outer.probs, key=lambda p: p[1])
                info = SimpleNamespace(
                    language=kwargs["language"] or language,
                    language_probability=share,
                    duration=7.3,
                    duration_after_vad=outer.speech_s,
                    all_language_probs=outer.probs,
                )
                words = [SimpleNamespace(start=a, end=b, word=w) for a, b, w in outer.words]
                heard = SimpleNamespace(
                    start=0.0, end=7.3, text=" general", avg_logprob=-0.3, no_speech_prob=0.1, words=words
                )
                return iter([heard]), info

        library = ModuleType("faster_whisper")
        library.WhisperModel = WhisperModel  # type: ignore[attr-defined]
        tokenizer = ModuleType("faster_whisper.tokenizer")
        tokenizer._LANGUAGE_CODES = ("bn", "en", "mr")  # type: ignore[attr-defined]
        monkeypatch.setitem(sys.modules, "faster_whisper", library)
        monkeypatch.setitem(sys.modules, "faster_whisper.tokenizer", tokenizer)


BENGALI = [(0.0, 0.8, "নাম"), (0.8, 1.2, " কী?"), (1.2, 1.6, " জানি"), (3.0, 3.4, " না")]


def _lines(capsys: pytest.CaptureFixture[str]) -> list[dict[str, object]]:
    return [json.loads(line) for line in capsys.readouterr().out.splitlines()]


def test_ai019_a_detected_language_is_written_down_by_its_own_model(
    audio_dir: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    library = OwnModels([("mr", 0.1), ("bn", 0.8)], BENGALI)
    library.install(monkeypatch)
    assert cli.main(["--model", "small", "--own-model", "bn=/m/bn", str(audio_dir / "speech.wav")]) == 0
    info, *segments = _lines(capsys)
    assert info["own_model"] == "used" and info["language"] == "bn" and info["language_probability"] == 0.8
    assert info["candidates"] == [["bn", 0.8], ["mr", 0.1]]
    # A cue ends with the sentence, and at the pause.
    assert [(s["start"], s["end"], s["text"]) for s in segments] == [
        (0.0, 1.2, "নাম কী?"),
        (1.2, 1.6, " জানি"),
        (3.0, 3.4, " না"),
    ]
    path, longest, asked = library.asked[-1]
    assert (path, longest, asked["temperature"], asked["language"]) == ("/m/bn", 880, 0.0, "bn")


def test_ai019_a_given_language_goes_straight_to_its_model(
    audio_dir: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    library = OwnModels([("mr", 0.2)], BENGALI)
    library.install(monkeypatch)
    wav = str(audio_dir / "speech.wav")
    assert cli.main(["--model", "small", "--language", "bn", "--own-model", "bn=/m/bn", wav]) == 0
    assert library.loaded == ["/m/bn"]
    assert "candidates" not in _lines(capsys)[0]


@pytest.mark.parametrize("given", [[], ["--language", "bn"]])
def test_ai019_without_the_model_nothing_is_made_up(
    given: list[str], audio_dir: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    OwnModels([("bn", 0.4), ("mr", 0.3)], BENGALI).install(monkeypatch)
    wav = str(audio_dir / "speech.wav")
    assert cli.main(["--model", "small", *given, "--own-model", "bn=", wav]) == 0
    (info,) = _lines(capsys)
    assert info["own_model"] == "missing" and info["language"] == "bn"


@pytest.mark.parametrize(
    ("probs", "more"), [([("mr", 0.22), ("bn", 0.13)], []), ([("bn", 0.9)], ["--task", "translate"])]
)
def test_ai019_other_languages_and_translations_stay_with_the_general_model(
    probs: list[tuple[str, float]],
    more: list[str],
    audio_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    library = OwnModels(probs, BENGALI)
    library.install(monkeypatch)
    wav = str(audio_dir / "speech.wav")
    assert cli.main(["--model", "small", *more, "--own-model", "bn=/m/bn", wav]) == 0
    info, segment = _lines(capsys)
    assert library.loaded == ["small"] and segment["text"] == " general" and "own_model" not in info
    assert ("candidates" in info) == (not more)


def test_ai019_a_recording_without_speech_names_no_likely_languages(
    audio_dir: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    library = OwnModels([("en", 0.35), ("mr", 0.2)], BENGALI)
    library.speech_s = 0.0
    library.install(monkeypatch)
    assert cli.main(["--model", "small", "--own-model", "bn=", str(audio_dir / "speech.wav")]) == 0
    assert "candidates" not in _lines(capsys)[0]


def test_ai019_a_long_sentence_is_cut_into_cues() -> None:
    words = [SimpleNamespace(start=i, end=i + 1.0, word=" x") for i in range(20)]
    assert [len(cue) for cue in cli.cues(words)] == [8, 8, 4]
    assert cli.cues([]) == []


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
