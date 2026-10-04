"""Running a bundled CLI tool from a tool adapter (04 §6). Not an adapter itself.

`run_tool` starts the tool in its own process group with the environment it is given (build it
with `core.egress.tool_env`), streams stdout lines to a callback, keeps the tail of stderr, and
kills the whole group when the run is cancelled or the tool exits. With `collect_stdout`, it keeps
all of stdout instead (up to STDOUT_KEEP bytes), for tools that print one JSON document.
"""

from __future__ import annotations

import asyncio
import contextlib
import os
import signal
from collections import deque
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from pathlib import Path

from heimdall.adapters.base import RunContext
from heimdall.core.errors import SourceUnavailable, Timeout

STDERR_KEEP = 64 * 1024
STDOUT_KEEP = 64 * 1024 * 1024  # collect_stdout: more than this is cut off and flagged
CHECK_EVERY_S = 2.0  # cancellation checks while the tool runs (04 §3 rule 5: ≤ 10 s)
EXIT_GRACE_S = 10.0  # after stdout closes, how long the tool may take to exit before it is killed


@dataclass(frozen=True)
class ToolRun:
    returncode: int
    stdout_tail: str  # the last 50 stdout lines
    stderr_tail: str
    cancelled: bool
    stdout: str = ""  # all of stdout, with collect_stdout
    stdout_truncated: bool = False


async def run_tool(
    ctx: RunContext,
    argv: list[str],
    *,
    env: dict[str, str],
    cwd: Path | None = None,
    on_line: Callable[[str], Awaitable[None]] | None = None,
    collect_stdout: bool = False,
) -> ToolRun:
    proc = await asyncio.create_subprocess_exec(
        *argv,
        cwd=cwd,
        env=env,
        stdin=asyncio.subprocess.DEVNULL,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.PIPE,
        start_new_session=True,  # its own process group, so children die with it
    )
    assert proc.stdout is not None
    assert proc.stderr is not None
    stderr_task = asyncio.create_task(_read_tail(proc.stderr))
    tail: deque[str] = deque(maxlen=50)
    out = bytearray()
    truncated = False
    cancelled = False
    finished = False
    try:
        while True:
            if ctx.cancelled.is_set():
                cancelled = True
                break
            if collect_stdout:
                try:
                    chunk = await asyncio.wait_for(proc.stdout.read(65536), timeout=CHECK_EVERY_S)
                except TimeoutError:
                    continue
                if not chunk:
                    finished = True
                    break
                room = STDOUT_KEEP - len(out)
                truncated = truncated or len(chunk) > room
                out += chunk[: max(room, 0)]
                continue
            try:
                raw = await asyncio.wait_for(proc.stdout.readline(), timeout=CHECK_EVERY_S)
            except TimeoutError:
                continue
            if not raw:
                finished = True
                break
            line = raw.decode(errors="replace").rstrip()
            tail.append(line)
            if on_line is not None:
                await on_line(line)
    finally:
        # Closing stdout comes just before the exit; killing it then would turn success into failure.
        if finished and proc.returncode is None:
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(proc.wait(), timeout=EXIT_GRACE_S)
        if proc.returncode is None:
            await kill(proc)
        await proc.wait()
        if not stderr_task.done():
            await asyncio.wait({stderr_task}, timeout=5)
    stderr = stderr_task.result() if stderr_task.done() and not stderr_task.cancelled() else ""
    text = out.decode(errors="replace")
    if collect_stdout:
        tail.extend(text.splitlines()[-50:])
    return ToolRun(proc.returncode or 0, "\n".join(tail), stderr, cancelled, text, truncated)


async def tool_version(argv: list[str], *, env: dict[str, str], timeout_s: float = 30) -> str:
    """The first line a `--version`-style command prints."""
    try:
        proc = await asyncio.create_subprocess_exec(
            *argv,
            env=env,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
            start_new_session=True,
        )
    except FileNotFoundError as exc:
        raise SourceUnavailable(f"{argv[0]} is not installed") from exc
    try:
        out, _ = await asyncio.wait_for(proc.communicate(), timeout=timeout_s)
    except TimeoutError as exc:
        await kill(proc)
        raise Timeout(f"{argv[0]} did not answer") from exc
    if proc.returncode != 0:
        raise SourceUnavailable(f"{argv[0]} does not start")
    lines = out.decode(errors="replace").strip().splitlines()
    return lines[0] if lines else ""


async def _read_tail(stream: asyncio.StreamReader) -> str:
    buf = bytearray()
    while chunk := await stream.read(65536):
        buf += chunk
        if len(buf) > STDERR_KEEP:
            del buf[: len(buf) - STDERR_KEEP]
    return buf.decode(errors="replace")


async def kill(proc: asyncio.subprocess.Process) -> None:
    with contextlib.suppress(ProcessLookupError, PermissionError):
        os.killpg(proc.pid, signal.SIGKILL)
    with contextlib.suppress(ProcessLookupError):
        proc.kill()
