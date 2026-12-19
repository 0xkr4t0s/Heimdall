"""Each tool's lock (card R24): hash-locked, pinned as its `requirements.in` says, and, until gate G3,
on the same versions as the frozen Python backend runs (`backend/uv.lock`), so the Rust worker calls
the very tools the reference called.

    uv run --no-project --python 3.12 --with pytest --with numpy==2.5.3 pytest tools/py
"""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
BACKEND_LOCK = HERE.parents[1] / "backend" / "uv.lock"
TOOLS = ("yt-dlp", "maigret", "sherlock", "transcribe")
# Tools the backend's own environment carries today; Maigret and Sherlock already had their own.
SHARED_WITH_BACKEND = ("yt-dlp", "transcribe")


def norm(name: str) -> str:
    return re.sub(r"[-_.]+", "-", name).lower()


def locked(tool: str) -> dict[str, str]:
    """name → version of every package in the tool's requirements.txt; each one carries hashes."""
    text = (HERE / tool / "requirements.txt").read_text(encoding="utf-8")
    pins: dict[str, str] = {}
    for block in re.split(r"\n(?=[A-Za-z0-9])", text):
        match = re.match(r"([A-Za-z0-9][A-Za-z0-9._-]*)==([^\s;\\]+)", block)
        if not match:
            continue
        assert "--hash=sha256:" in block, f"{tool}: {match[1]} has no hash"
        pins[norm(match[1])] = match[2]
    return pins


@pytest.mark.parametrize("tool", TOOLS)
def test_lock_is_hashed_and_follows_its_input(tool: str) -> None:
    pins = locked(tool)
    assert pins
    for line in (HERE / tool / "requirements.in").read_text(encoding="utf-8").splitlines():
        match = re.match(r"([A-Za-z0-9._-]+)(?:\[[^]]*\])?==(\S+)", line.strip())
        if match:
            assert pins[norm(match[1])] == match[2], f"{tool}: {match[1]} is not locked at {match[2]}"


@pytest.mark.parametrize("tool", SHARED_WITH_BACKEND)
def test_lock_matches_the_python_reference(tool: str) -> None:
    if not BACKEND_LOCK.exists():
        pytest.skip("backend/ is gone (gate G3)")
    backend = {norm(p["name"]): p["version"] for p in tomllib.loads(BACKEND_LOCK.read_text())["package"]}
    differ = {
        name: (version, backend[name])
        for name, version in locked(tool).items()
        if name in backend and backend[name] != version
    }
    assert not differ, f"{tool} differs from backend/uv.lock (tool, backend): {differ}"
    missing = [name for name in locked(tool) if name not in backend]
    assert not missing, f"{tool} locks packages the backend doesn't have: {missing}"
