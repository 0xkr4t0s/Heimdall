"""browser_warmup: open a browser adapter's profile in the live view so the operator can accept
consent screens and do one search by hand (10-runbook §2). Run it once per engine after setup and
after a profile is recycled.

The run borrows the target adapter's profile and egress route (`browser_of`), so the cookies it
leaves behind are the ones that adapter will use.
"""

from __future__ import annotations

from pydantic import BaseModel, Field, HttpUrl

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta

HANDOFF_TIMEOUT_S = 1800


class WarmupInput(BaseModel):
    adapter: str = Field(pattern=r"^[a-z0-9_]{1,80}$", description="The browser adapter to warm up")
    start_url: HttpUrl | None = Field(default=None, description="Page to open first, e.g. the engine")


class WarmupResult(BaseModel):
    profile: str


class BrowserWarmup(Adapter):
    meta = load_meta(__file__)
    Input = WarmupInput
    Result = WarmupResult

    def browser_of(self, inp: WarmupInput) -> str:
        return inp.adapter

    async def run(self, ctx: RunContext, inp: WarmupInput) -> RunSummary:
        browser = ctx.browser
        if inp.start_url is not None:
            await browser.page.goto(str(inp.start_url))
        await ctx.needs_human(
            f"Warm up the {inp.adapter} profile ({browser.profile}): accept any consent screens and do "
            "one search by hand, then resume.",
            timeout_s=HANDOFF_TIMEOUT_S,
        )
        if ctx.cancelled.is_set():
            return RunSummary(message="cancelled before the warm-up was finished")
        await ctx.result(WarmupResult(profile=browser.profile))
        return RunSummary(message=f"warmed up {browser.profile}", results=1)
