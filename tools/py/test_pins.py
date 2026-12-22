"""Each tool's lock (card R24): hash-locked, and pinned as its `requirements.in` says.

uv run --no-project --python 3.12 --with pytest --with numpy==2.5.3 pytest tools/py
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

HERE = Path(__file__).resolve().parent
TOOLS = ("yt-dlp", "maigret", "sherlock", "holehe", "transcribe")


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
