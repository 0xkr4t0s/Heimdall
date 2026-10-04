"""adapters.tool_kit (04 §6): subprocess lifecycle for tool adapters."""

from __future__ import annotations

import asyncio
import sys
import time
from pathlib import Path

import pytest

from heimdall.adapters import tool_kit
from heimdall.adapters.demo_echo import ADAPTER
from heimdall.adapters.testing import FakeContext
from heimdall.adapters.tool_kit import run_tool, tool_version

ENV = {"PATH": "/usr/bin:/bin"}


def py(code: str) -> list[str]:
    return [sys.executable, "-c", code]


async def test_a_tool_that_exits_just_after_closing_stdout_succeeds(tmp_path: Path) -> None:
    """Regression (2026-10-04, Linux): ffprobe was killed between closing stdout and exiting, and
    its success read as a failure."""
    code = "import os, sys, time; print('done', flush=True); os.close(1); time.sleep(0.5); sys.exit(0)"
    run = await run_tool(FakeContext(ADAPTER, scratch=tmp_path), py(code), env=ENV)
    assert run.returncode == 0 and run.stdout_tail == "done" and not run.cancelled


async def test_lines_stream_and_exit_codes_pass_through(tmp_path: Path) -> None:
    seen: list[str] = []

    async def on_line(line: str) -> None:
        seen.append(line)

    code = "import sys; print('a'); print('b'); print('oops', file=sys.stderr); sys.exit(3)"
    run = await run_tool(FakeContext(ADAPTER, scratch=tmp_path), py(code), env=ENV, on_line=on_line)
    assert seen == ["a", "b"] and run.returncode == 3 and "oops" in run.stderr_tail


async def test_collect_stdout_keeps_everything_including_long_lines(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ExifTool prints one JSON document whose lines (e.g. an XMP packet) can pass asyncio's 64 KiB
    line limit."""
    code = "import sys; sys.stdout.write('x' * 200_000 + '\\nend\\n')"
    ctx = FakeContext(ADAPTER, scratch=tmp_path)
    run = await run_tool(ctx, py(code), env=ENV, collect_stdout=True)
    assert run.returncode == 0 and run.stdout == "x" * 200_000 + "\nend\n" and not run.stdout_truncated
    assert run.stdout_tail.endswith("end")
    monkeypatch.setattr(tool_kit, "STDOUT_KEEP", 1000)
    run = await run_tool(ctx, py(code), env=ENV, collect_stdout=True)
    assert len(run.stdout) == 1000 and run.stdout_truncated and run.returncode == 0


async def test_core005_cancellation_kills_the_tool(tmp_path: Path) -> None:
    ctx = FakeContext(ADAPTER, scratch=tmp_path)
    asyncio.get_running_loop().call_later(0.3, ctx.cancelled.set)
    started = time.monotonic()
    run = await run_tool(ctx, py("import time; time.sleep(60)"), env=ENV)
    assert run.cancelled and time.monotonic() - started < 5


async def test_tool_version_reads_the_first_line() -> None:
    assert await tool_version(py("print('tool 1.2.3'); print('more')"), env=ENV) == "tool 1.2.3"
