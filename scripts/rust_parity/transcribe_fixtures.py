"""Parity fixtures for the transcription CLI of `tools/py/transcribe/` (card R24, ADR-0043), written by
the Python reference engine `backend/heimdall/adapters/media_transcribe/engine.py`.

Both engines run on the cases of `tools/py/transcribe/stub_whisper.py`, with a stand-in for
faster-whisper that records how it was driven; `tools/py/transcribe/test_transcribe.py` reads what
this writes and must agree with it. It needs only numpy (the engine is standalone):

    uv run --no-project --python 3.12 --with numpy==2.5.3 python scripts/rust_parity/transcribe_fixtures.py

`--check` compares with the committed file instead of writing it. Every value is made up and a rerun
writes the same file.

What it writes, `tools/py/transcribe/fixtures/engine_cases.json`: per case, the argv, the exit code,
the lines printed on stdout (or, for a usage error, only the code), an uncaught error's class and
message, and the calls made to the stand-in library (the model's options; the transcription's options
and the audio's dtype, length and sum).
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import sys
import tempfile
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parents[2]
ENGINE = ROOT / "backend" / "heimdall" / "adapters" / "media_transcribe" / "engine.py"
TOOL = ROOT / "tools" / "py" / "transcribe"
OUT = TOOL / "fixtures" / "engine_cases.json"


def load(path: Path, name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec
    assert spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def cases(engine_path: Path) -> list[dict[str, object]]:
    stub = load(TOOL / "stub_whisper.py", "stub_whisper")
    engine = load(engine_path, f"engine_{engine_path.stem}")
    out: list[dict[str, object]] = []
    cwd = Path.cwd()
    with tempfile.TemporaryDirectory() as tmp:
        stub.write_audio(Path(tmp))
        os.chdir(tmp)
        try:
            for name, argv, fail in stub.CASES:
                result = stub.run_case(engine.main, argv, fail)
                out.append({"name": name, "argv": argv, **result})
        finally:
            os.chdir(cwd)
    return out


def render(data: object) -> str:
    return json.dumps(data, indent=1, ensure_ascii=False, sort_keys=True) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    text = render(cases(ENGINE))
    if args.check:
        if OUT.read_text(encoding="utf-8") != text:
            sys.stderr.write(
                f"{OUT.relative_to(ROOT)} is out of date; rerun scripts/rust_parity/transcribe_fixtures.py\n"
            )
            return 1
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
