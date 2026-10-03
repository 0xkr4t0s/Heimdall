"""demo_echo: the reference adapter for agents (M0.10).

It shows every part of the contract: typed input, progress, results, evidence capture,
cancellation checks, typed errors and the human hand-off. It makes no network calls.
"""

from __future__ import annotations

import asyncio
from typing import Literal

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.demo_echo.parse import EchoResult, echo_lines
from heimdall.core.errors import ERROR_CLASSES, InvalidInput


class EchoInput(BaseModel):
    message: str = Field(min_length=1, max_length=2000)
    steps: int = Field(default=3, ge=1, le=50)
    delay_s: float = Field(default=0.2, ge=0, le=10)
    # Test switches: make the run fail with a typed error, hang, or ask for a human.
    fail_with: Literal["RateLimited", "SourceUnavailable", "Timeout", "Blocked", "ParseError"] | None = None
    fail_after_step: int = 0
    hang: bool = False
    ask_human: bool = False


class DemoEcho(Adapter):
    meta = load_meta(__file__)
    Input = EchoInput
    Result = EchoResult

    async def run(self, ctx: RunContext, inp: EchoInput) -> RunSummary:
        lines = echo_lines(inp.message, inp.steps, str(ctx.config.get("prefix", "echo")))
        if not lines:
            raise InvalidInput("nothing to echo")
        await ctx.rate.acquire()
        await ctx.capture(inp.message.encode(), mime="text/plain", origin="api", original_name="message.txt")
        if inp.ask_human:
            await ctx.needs_human("demo hand-off: select Resume to continue", timeout_s=60)
        for line in lines:
            if ctx.cancelled.is_set():
                break
            if inp.fail_with and line.step > inp.fail_after_step:
                raise ERROR_CLASSES[inp.fail_with](f"demo failure at step {line.step}")
            await ctx.result(line)
            await ctx.progress(100 * line.step / line.total, line.text)
            await asyncio.sleep(inp.delay_s)
        if inp.hang:
            await ctx.cancelled.wait()  # only cancellation or the run timeout ends this
        return RunSummary(message=f"echoed {len(lines)} lines", results=len(lines), evidence=1)
