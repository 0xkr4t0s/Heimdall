"""demo_geolocate: a scripted geolocation agent (MG.7a; 13 §4, §6).

One run is one round, as the agent runtime starts it: input `{investigation_id, round}`. It plays
the round's entry of its script the way a real agent round works: read the investigation and the
last round's tool results (`ctx.read_geoint`), look at the tools on offer (`ctx.geoint.tools`), write
a trail step, clues and candidates (`ctx.geoint`), report tokens, and end the round with tool calls
or `done` (`ctx.geoint.finish_round`). It calls no model and nothing outside. `ai_geolocate` (MG.7b)
replaces the script with prompts.
"""

from __future__ import annotations

import asyncio
import contextlib
from collections.abc import Sequence

from pydantic import BaseModel, Field

from heimdall.adapters.base import Adapter, RunContext, RunSummary, load_meta
from heimdall.adapters.demo_geolocate.script import CLUES, RoundScript, fill, parse_script
from heimdall.core.errors import ParseError
from heimdall.geoint.types import ToolRequest, Usage, tool_results

AI = {"provider": "script", "model": "demo_geolocate", "prompt": "demo_script.v1"}


class RoundInput(BaseModel):
    """What the agent runtime gives every round (13 §4)."""

    investigation_id: str = Field(pattern=r"^[0-9A-HJKMNP-TV-Z]{26}$")
    round: int = Field(ge=1)


class DemoRound(BaseModel):
    round: int
    clues: int = 0
    candidates: int = 0
    tool_calls: int = 0
    done: str | None = None


class DemoGeolocate(Adapter):
    meta = load_meta(__file__)
    Input = RoundInput
    Result = DemoRound

    def __init__(self, script: Sequence[RoundScript] | None = None) -> None:
        self._script = list(script) if script is not None else None  # tests; else the `script` config

    async def run(self, ctx: RunContext, inp: RoundInput) -> RunSummary:
        script = self._script if self._script is not None else parse_script(ctx.config.get("script"))
        inv = inp.investigation_id
        g = ctx.geoint
        state = await ctx.read_geoint(inv)
        box = await g.tools(inv)
        previous = tool_results(state.steps, round=inp.round - 1)
        kind = "triage" if inp.round == 1 else "round"
        seen = {
            "tools_on_offer": [t.tool for t in box.tools],
            "tool_results": [{"call_id": r.call_id, "tool": r.tool, "status": r.status} for r in previous],
        }
        if inp.round > len(script):
            why = "the script has no more rounds"
            await g.add_step(inv, kind, {"n": inp.round, "note": why, **seen})
            await g.finish_round(inv, done=why)
            await ctx.result(DemoRound(round=inp.round, done=why))
            return RunSummary(message=f"round {inp.round}: {why}", results=1)
        r = script[inp.round - 1]
        await g.add_step(inv, kind, {"n": inp.round, "note": r.note, **seen})
        if r.fail:
            raise ParseError(r.fail)
        clue_ids = await g.add_clues(inv, r.clues, ai=AI) if r.clues else []
        if r.candidates:
            candidates = [
                c.model_copy(update={"supports": clue_ids}) if c.supports == [CLUES] else c
                for c in r.candidates
            ]
            await g.add_candidates(inv, candidates, ai=AI)
        if r.input_tokens:
            await g.update(inv, used=Usage(input_tokens=r.input_tokens))
        if r.wait_s:
            with contextlib.suppress(TimeoutError):
                await asyncio.wait_for(ctx.cancelled.wait(), timeout=r.wait_s)
        if ctx.cancelled.is_set():
            return RunSummary(message=f"round {inp.round}: cancelled")
        last_evidence = next((e.sha256 for res in reversed(previous) for e in reversed(res.evidence)), None)
        subject = state.investigation.subject_sha256
        calls = [
            ToolRequest(
                tool=t.tool,
                input=fill(t.input, subject=subject, last_evidence=last_evidence),
                reason=t.reason,
            )
            for t in r.tools
        ]
        await g.finish_round(inv, tool_calls=calls, done=r.done)
        out = DemoRound(
            round=inp.round,
            clues=len(r.clues),
            candidates=len(r.candidates),
            tool_calls=len(calls),
            done=r.done,
        )
        await ctx.result(out)
        return RunSummary(message=f"round {inp.round}: {len(calls)} tool calls", results=1)
